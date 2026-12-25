//! Swaps vCards and starred talks with a badge over this computer's Bluetooth adapter.
//!
//! The adapter must be free (`bluetoothctl power off`), and opening it needs
//! CAP_NET_ADMIN.

use std::error::Error;
use std::path::PathBuf;

use badge_ble::proto::recv::Incoming;
use badge_ble::proto::{Addr, Name, Reason, vcard};
use badge_ble::trouble_host::prelude::*;
use badge_ble::{Event, Node, Resources};
use badge_core::friends::payload::{self, FavPayload};
use badge_core::schedule::model::event_key;
use bt_hci::cmd::info::ReadBdAddr;
use bt_hci::controller::ExternalController;
use bt_hci_linux::Transport;
use embassy_time::Duration;
use tokio::io::{AsyncBufReadExt as _, BufReader, Lines, Stdin};

/// The name other badges see.
const NAME: &str = "Charon laptop";

const USAGE: &str = "usage: badge-peer [--hci N] scan
       badge-peer [--hci N] send CARD.vcf [NAME-OR-ADDRESS]
       badge-peer [--hci N] stars YEAR EVENT-UID...
       badge-peer [--hci N] receive [OUTPUT.vcf]

Commands keep running, so a second swap shows whether it works without a code.";

enum Command {
    Scan,
    Send { mime: &'static str, payload: Vec<u8>, to: Option<String> },
    Receive(Option<PathBuf>),
}

fn parse_args() -> Result<(u16, Command), Box<dyn Error>> {
    let mut args = std::env::args().skip(1).peekable();
    let mut hci = 0;
    if args.next_if_eq("--hci").is_some() {
        hci = args.next().ok_or(USAGE)?.trim_start_matches("hci").parse()?;
    }
    let command = match args.next().as_deref() {
        Some("scan") => Command::Scan,
        Some("send") => {
            let card = std::fs::read(args.next().ok_or(USAGE)?)?;
            Command::Send {
                mime: vcard::MIME,
                payload: vcard::to_stored(&card)?.into_bytes(),
                to: args.next(),
            }
        }
        Some("stars") => {
            let year = args.next().ok_or(USAGE)?.parse()?;
            let keys = args.map(|uid| event_key(&uid, "", 0)).collect();
            let payload = payload::encode(&FavPayload { year, nick: NAME.into(), keys });
            Command::Send { mime: payload::MIME, payload, to: None }
        }
        Some("receive") => Command::Receive(args.next().map(PathBuf::from)),
        _ => return Err(USAGE.into()),
    };
    Ok((hci, command))
}

fn accept(mime: &str, len: usize) -> Result<(), Reason> {
    match mime {
        vcard::MIME if len <= vcard::MAX_LEN => Ok(()),
        vcard::MIME => Err(Reason::Refused),
        payload::MIME => Ok(()),
        _ => Err(Reason::NoHandler),
    }
}

fn show(addr: Addr) -> String {
    let hex: Vec<_> = addr.bytes.iter().rev().map(|b| format!("{b:02X}")).collect();
    hex.join(":")
}

struct Console(Lines<BufReader<Stdin>>);

impl Console {
    async fn yes(&mut self, question: &str) -> bool {
        println!("{question} [y/n]");
        matches!(self.0.next_line().await, Ok(Some(line)) if line.trim().eq_ignore_ascii_case("y"))
    }

    async fn pause(&mut self, text: &str) {
        println!("{text}");
        let _ = self.0.next_line().await;
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("badge_ble=info,warn")).init();
    let (hci, command) = parse_args()?;
    let transport = Transport::new(hci).map_err(|e| {
        format!("cannot open hci{hci}: {e}. Is it powered off in BlueZ, and do you have CAP_NET_ADMIN?")
    })?;
    let controller = ExternalController::<_, 8>::new(transport);

    let mut resources = Resources::new();
    let stack = badge_ble::trouble_host::new(controller, &mut resources)
        .set_io_capabilities(IoCapabilities::DisplayYesNo)
        .build();
    // The address is set below, once the running stack can ask the adapter.
    let node = Node::new(Addr { bytes: [0; 6], random: false });
    node.set_name(NAME);

    tokio::select! {
        () = badge_ble::run(&node, &stack, &accept) => Err("the Bluetooth adapter stopped".into()),
        result = async {
            let own = stack.command(ReadBdAddr::new()).await.map_err(|e| format!("{e:?}"))?;
            let own = Addr { bytes: own.raw().try_into()?, random: false };
            node.set_address(own);
            println!("This computer is {} as \"{NAME}\"", show(own));
            run(&node, command).await
        } => result,
    }
}

async fn run(node: &Node, command: Command) -> Result<(), Box<dyn Error>> {
    let mut console = Console(BufReader::new(tokio::io::stdin()).lines());
    match command {
        Command::Scan => {
            node.scan(Duration::from_secs(8));
            tokio::time::sleep(std::time::Duration::from_secs(8)).await;
            for p in node.peers() {
                println!("{}  {:>4} dBm  {}", show(p.addr), p.rssi, p.name);
            }
            Ok(())
        }
        Command::Send { mime, payload, to } => loop {
            let (addr, name) = find(node, to.as_deref()).await;
            println!("Sending {} bytes to {name} ({})", payload.len(), show(addr));
            node.send(addr, mime, &payload);
            exchange(node, &mut console, None).await;
            console.pause("Press Enter to send again.").await;
        },
        Command::Receive(output) => {
            node.set_visible(true);
            println!("Waiting for a badge to send a card.");
            loop {
                exchange(node, &mut console, output.as_ref()).await;
            }
        }
    }
}

async fn find(node: &Node, wanted: Option<&str>) -> (Addr, Name) {
    println!("Looking for badges. The other one must be awake with its beacon on.");
    loop {
        node.scan(Duration::from_secs(4));
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        let found = node.peers().into_iter().find(|p| {
            wanted.is_none_or(|w| p.name.eq_ignore_ascii_case(w) || show(p.addr).eq_ignore_ascii_case(w))
        });
        if let Some(p) = found {
            return (p.addr, p.name);
        }
    }
}

/// Handles events until a transfer ended.
async fn exchange(node: &Node, console: &mut Console, output: Option<&PathBuf>) {
    loop {
        match node.event().await {
            Event::Prompt => {
                let question = node.pending().map(|o| describe(&o)).unwrap_or_default();
                let accept = console.yes(&question).await;
                node.respond(accept);
            }
            Event::Code(code) => {
                let same =
                    console.yes(&format!("Does the badge show {:03} {:03}?", code / 1000, code % 1000)).await;
                node.confirm_code(same);
            }
            Event::Deliver => {
                let stars = node.with_payload(|offer, bytes| {
                    (offer.mime == payload::MIME).then(|| payload::decode(bytes))
                });
                if let Some(Some(stars)) = stars {
                    println!("{stars:?}");
                    node.delivered(stars.is_ok());
                    continue;
                }
                let card = node.with_payload(|_, bytes| vcard::to_stored(bytes));
                let ok = match card {
                    Some(Ok(card)) => {
                        println!("{card}");
                        output.is_none_or(|path| std::fs::write(path, &card).is_ok())
                    }
                    Some(Err(e)) => {
                        println!("Refused the card: {e}");
                        false
                    }
                    None => false,
                };
                node.delivered(ok);
            }
            Event::Remember(bond, name) => {
                println!("Remembered {name}, key security {:?}", bond.security_level);
            }
            Event::Forget(addr) => println!("Forgot {}", show(addr)),
            Event::Received(result) => return println!("Receive ended: {result:?}"),
            Event::Sent(result) => return println!("Send ended: {result:?}"),
            Event::RememberPhone(_)
            | Event::ForgetPhone(_)
            | Event::Companion(_)
            | Event::CompanionConnected(_) => {}
        }
    }
}

fn describe(offer: &Incoming) -> String {
    match offer.known_name() {
        Some(name) => {
            format!("{name} (known badge) offers {} bytes of {}. Accept?", offer.total_len, offer.mime)
        }
        None => format!(
            "\"{}\" (unverified) offers {} bytes of {}. Accept?",
            offer.offered_name, offer.total_len, offer.mime
        ),
    }
}
