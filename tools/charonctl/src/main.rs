//! Talks to a badge that runs Charon over its USB serial port.

mod schedule;

use std::error::Error;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serial2::SerialPort;

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "usage: charonctl [--port PATH] COMMAND

  time                      set the badge's clock from this computer
  schedule FILE|URL         load a schedule: iCal, or JSON from frab or pretalx
  card FILE.vcf             set your own card
  add FILE.vcf              add a card to the received ones
  cards [DIRECTORY]         list the received cards, or save them
  wifi [NAME | off]         choose the network, asks for its password
  source [URL]              where Wi-Fi loads the schedule from
  sync time|schedule        set the clock or load the schedule over Wi-Fi
  qr 4-9 [LABEL TEXT]       put a QR code behind a number key, or remove it
  screen FILE.png           save what the screen shows (debug builds)
  log                       print what the radio did last
  run COMMAND...            send one command as it is";

/// How long the badge may stay silent. Storing a schedule takes the longest.
const SILENCE: Duration = Duration::from_secs(20);
/// Schedule bytes per line, as hex below the badge's limit of 256.
const LINE_BYTES: usize = 120;

struct Badge {
    port: SerialPort,
    pending: Vec<u8>,
}

impl Badge {
    fn open(path: Option<PathBuf>) -> Result<Self> {
        let path = path.map_or_else(find_port, Ok)?;
        // USB ignores the rate.
        let mut port = SerialPort::open(&path, 115_200).map_err(|e| format!("{}: {e}", path.display()))?;
        port.set_read_timeout(Duration::from_millis(100))?;
        let mut badge = Self { port, pending: Vec::new() };
        // Whatever the terminal echoed before must not become part of a command.
        badge.write("")?;
        std::thread::sleep(Duration::from_millis(300));
        badge.port.discard_input_buffer()?;
        badge.command("PING")?;
        Ok(badge)
    }

    fn write(&mut self, line: &str) -> Result {
        self.port.write_all(format!("{line}\r\n").as_bytes())?;
        Ok(())
    }

    /// The next line that is not log output.
    fn line(&mut self) -> Result<String> {
        let start = Instant::now();
        loop {
            if let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line).trim_end().to_owned();
                if !is_log(&line) {
                    return Ok(line);
                }
                continue;
            }
            let mut buf = [0; 4096];
            match self.port.read(&mut buf) {
                Ok(n) => self.pending.extend_from_slice(&buf[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
                Err(e) => return Err(e.into()),
            }
            if start.elapsed() > SILENCE {
                return Err("the badge does not answer".into());
            }
        }
    }

    /// Sends a command and returns its answer up to the final status line.
    fn command(&mut self, command: &str) -> Result<Vec<String>> {
        self.write(command)?;
        let mut answer = Vec::new();
        loop {
            let line = self.line()?;
            if let Some(error) = line.strip_prefix("ERR") {
                return Err(error.trim_start_matches("OR").trim_start_matches([':', ' ']).into());
            }
            let last = line.starts_with("OK") || line == "PONG";
            answer.push(line);
            if last {
                return Ok(answer);
            }
        }
    }

    /// Runs a command whose answer has no final line, using one that has.
    fn listing(&mut self, command: &str) -> Result<Vec<String>> {
        self.write(command)?;
        let mut lines = self.command("PING")?;
        lines.pop();
        lines.retain(|l| !l.is_empty());
        Ok(lines)
    }

    fn paste_card(&mut self, command: &str, file: &Path) -> Result {
        let card = fs::read_to_string(file)?;
        self.write(command)?;
        self.line()?;
        for line in card.lines() {
            self.write(line)?;
        }
        print_all(&self.command("---")?);
        Ok(())
    }
}

/// `[I 12.345] text` and the like.
fn is_log(line: &str) -> bool {
    let mut chars = line.chars();
    chars.next() == Some('[')
        && chars.next().is_some_and(|c| "EWIDT".contains(c))
        && chars.next() == Some(' ')
}

fn find_port() -> Result<PathBuf> {
    let dir = "/dev/serial/by-id";
    let ports = fs::read_dir(dir).map_err(|_| "no serial port found, is the badge plugged in?")?;
    for port in ports {
        let path = port?.path();
        if path.to_string_lossy().contains("CDC_Badge_Charon") {
            return Ok(path);
        }
    }
    Err(format!("no Charon badge in {dir}, use --port").into())
}

fn print_all(lines: &[String]) {
    for line in lines {
        println!("{line}");
    }
}

fn load_schedule(badge: &mut Badge, source: &str) -> Result {
    let bytes = if source.starts_with("http://") || source.starts_with("https://") {
        let mut body = ureq::get(source).call()?.into_body();
        body.with_config().limit(64 << 20).read_to_vec()?
    } else {
        fs::read(source)?
    };
    let schedule = schedule::parse(&bytes)?;
    println!("{} events of {}, {} left out", schedule.events.len(), schedule.year, schedule.dropped);
    let blob = badge_core::schedule::store::encode(&schedule);
    badge.command(&format!("SCHEDULE BEGIN {}", blob.len()))?;
    let mut line = String::new();
    for part in blob.chunks(LINE_BYTES) {
        line.clear();
        line.push_str("S ");
        for byte in part {
            use std::fmt::Write;
            write!(line, "{byte:02x}")?;
        }
        badge.write(&line)?;
    }
    print_all(&badge.command("SCHEDULE END")?);
    Ok(())
}

fn save_cards(badge: &mut Badge, dir: Option<&str>) -> Result {
    let cards = badge.listing("VCARD LIST")?;
    print_all(&cards);
    let Some(dir) = dir else { return Ok(()) };
    fs::create_dir_all(dir)?;
    for card in cards {
        let slot = card.split_whitespace().next().unwrap_or_default();
        if slot.parse::<u16>().is_err() {
            continue;
        }
        let text = badge.listing(&format!("VCARD GET {slot}"))?.join("\r\n") + "\r\n";
        fs::write(Path::new(dir).join(format!("{slot}.vcf")), text)?;
    }
    Ok(())
}

fn save_screen(badge: &mut Badge, file: &str) -> Result {
    let lines = badge.listing("SCREEN")?;
    let hex: String = lines.iter().filter_map(|l| l.strip_prefix("SCREEN ")).collect();
    if hex.len() != 2 * 296 / 8 * 128 {
        return Err("this firmware cannot show its screen".into());
    }
    let pixels = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut encoder = png::Encoder::new(fs::File::create(file)?, 296, 128);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::One);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}

fn main() -> Result {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut port = None;
    if args.first().is_some_and(|a| a == "--port") {
        port = args.get(1).map(PathBuf::from);
        args.drain(..args.len().min(2));
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if matches!(args[..], [] | ["-h" | "--help" | "help", ..]) {
        println!("{USAGE}");
        return Ok(());
    }
    let mut open = || Badge::open(port.take());
    match args[..] {
        ["time"] => {
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            open()?.command(&format!("SET_DATE {now}"))?;
        }
        ["schedule", source] => load_schedule(&mut open()?, source)?,
        ["card", file] => open()?.paste_card("VCARD SET", Path::new(file))?,
        ["add", file] => open()?.paste_card("VCARD ADD", Path::new(file))?,
        ["cards"] => save_cards(&mut open()?, None)?,
        ["cards", dir] => save_cards(&mut open()?, Some(dir))?,
        ["wifi"] => print_all(&open()?.command("WIFI")?),
        ["wifi", "off"] => print_all(&open()?.command("WIFI OFF")?),
        ["wifi", name] => {
            let password = rpassword::prompt_password(format!("Password of {name}, empty if open: "))?;
            print_all(&open()?.command(&format!("WIFI {name}|{password}"))?);
        }
        ["source"] => print_all(&open()?.command("SOURCE")?),
        ["source", url] => print_all(&open()?.command(&format!("SOURCE {url}"))?),
        ["sync", what @ ("time" | "schedule")] => {
            print_all(&open()?.command(&format!("SYNC {}", what.to_uppercase()))?);
        }
        ["qr", number] => print_all(&open()?.command(&format!("QR {number}"))?),
        ["qr", number, label, text] => print_all(&open()?.command(&format!("QR {number} {label}|{text}"))?),
        ["screen", file] => save_screen(&mut open()?, file)?,
        ["log"] => {
            // These lines look like log output, so nothing is filtered.
            let mut badge = open()?;
            badge.write("LOG")?;
            let mut idle = Instant::now();
            let mut buf = [0; 4096];
            while idle.elapsed() < Duration::from_millis(700) {
                if let Ok(n) = badge.port.read(&mut buf) {
                    std::io::stdout().write_all(&buf[..n])?;
                    idle = Instant::now();
                }
            }
        }
        ["run", ref words @ ..] if !words.is_empty() => print_all(&open()?.listing(&words.join(" "))?),
        _ => return Err(USAGE.into()),
    }
    Ok(())
}
