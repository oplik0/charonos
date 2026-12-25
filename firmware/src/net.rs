//! Wi-Fi, for one job at a time. The radio is off before and after.

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::{format, vec};

use badge_core::congress::Congress;
use badge_core::schedule::feed::{FEED_ZONE, Feed};
use badge_core::schedule::model::Schedule;
use badge_net::{http, ntp};
use embassy_futures::select::{Either, select};
use embassy_net::dns::DnsQueryType;
use embassy_net::tcp::TcpSocket;
use embassy_net::udp::{PacketMetadata, UdpSocket};
use embassy_net::{Config, IpAddress, Stack, StackResources};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, with_timeout};
use esp_hal::peripherals::WIFI;
use esp_hal::rng::Rng;
use esp_hal::rtc_cntl::WakeLock;
use esp_radio::wifi::sta::StationConfig;
use esp_radio::wifi::{AuthenticationMethodConfig, ControllerConfig, Interface, WifiController};

use crate::clock;

const TIME_SERVER: &str = "pool.ntp.org";
const JOIN: Duration = Duration::from_secs(20);
const ANSWER: Duration = Duration::from_secs(3);
/// For everything. A venue with a bad network must not empty the battery.
const JOB: Duration = Duration::from_secs(180);
const REDIRECTS: usize = 3;

pub struct Job {
    pub ssid: String,
    /// Empty for an open network.
    pub password: String,
    /// Its address, where `{year}` stands for that of the congress. Without
    /// one, only the time is set.
    pub schedule: Option<String>,
}

pub enum News {
    Joined,
    /// The clock is set.
    Time,
    /// Received and, if known, total bytes.
    Loading(usize, Option<usize>),
    Schedule(Box<Schedule>),
    /// The radio is off again.
    Done(Result<(), String>),
}

static JOBS: Signal<CriticalSectionRawMutex, Job> = Signal::new();
pub static NEWS: Channel<CriticalSectionRawMutex, News, 4> = Channel::new();

pub fn start(job: Job) {
    JOBS.signal(job);
}

struct Random;

impl embassy_crypto::driver::Rng for Random {
    fn fill_bytes(buffer: &mut [u8]) {
        // Real randomness, because it is only used while the radio is on.
        Rng::new().read(buffer);
    }
}

embassy_crypto::rng_impl!(Random);

struct Clock;

impl badge_net::TlsClock for Clock {
    fn now() -> Option<u64> {
        // An unset clock passes no certificate, instead of every one.
        Some(clock::now().unwrap_or(0) as u64)
    }
}

#[embassy_executor::task]
pub async fn task(mut wifi: WIFI<'static>) {
    loop {
        let job = JOBS.wait().await;
        let result = {
            let _awake = WakeLock::new();
            with_timeout(JOB, run(wifi.reborrow(), &job)).await
        };
        let result = result.unwrap_or_else(|_| Err("Too slow, gave up".into()));
        if let Err(e) = &result {
            log::warn!("[net] {e}");
        }
        log::info!("[net] off");
        NEWS.send(News::Done(result)).await;
    }
}

async fn run(wifi: WIFI<'_>, job: &Job) -> Result<(), String> {
    let authentication = if job.password.is_empty() {
        AuthenticationMethodConfig::Open
    } else {
        let password = job.password.as_str().try_into().map_err(|_| "The password is too long")?;
        AuthenticationMethodConfig::WpaWpa2Personal(password)
    };
    let ssid = job.ssid.as_str().try_into().map_err(|_| "The network name is too long")?;
    let station = StationConfig::default().with_ssid(ssid).with_authentication(authentication);
    let config = ControllerConfig::default().with_initial_config(esp_radio::wifi::Config::Station(station));
    let interface = Interface::station();
    let mut controller = WifiController::new(wifi, config).map_err(|e| format!("Wi-Fi: {e:?}"))?;
    match with_timeout(JOIN, controller.connect_async()).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => {
            log::warn!("[net] {e:?}");
            return Err(format!("Could not join {}", job.ssid));
        }
        Err(_) => return Err(format!("{} does not answer", job.ssid)),
    }
    let mut resources = StackResources::<4>::new();
    let seed = u64::from(Rng::new().random()) << 32 | u64::from(Rng::new().random());
    let (stack, mut runner) =
        embassy_net::new(interface, Config::dhcpv4(Default::default()), &mut resources, seed);
    match select(runner.run(), work(stack, job)).await {
        Either::Second(result) => result,
    }
}

async fn work(stack: Stack<'_>, job: &Job) -> Result<(), String> {
    with_timeout(JOIN, stack.wait_config_up()).await.map_err(|_| "No address from the network")?;
    log::info!("[net] joined {}", job.ssid);
    NEWS.send(News::Joined).await;
    // First, because checking a certificate needs the date.
    set_time(stack).await?;
    NEWS.send(News::Time).await;
    if let Some(url) = &job.schedule {
        let now = FEED_ZONE.to_local(clock::now().unwrap_or(0));
        let url = Congress::from_local_date(now.year, now.month).fill(url);
        let schedule = load(stack, url).await?;
        NEWS.send(News::Schedule(Box::new(schedule))).await;
    }
    Ok(())
}

async fn resolve(stack: Stack<'_>, host: &str) -> Result<IpAddress, String> {
    let found = stack.dns_query(host, DnsQueryType::A).await.ok();
    found.and_then(|list| list.first().copied()).ok_or_else(|| format!("{host} not found"))
}

async fn set_time(stack: Stack<'_>) -> Result<(), String> {
    let (mut rx_meta, mut tx_meta) = ([PacketMetadata::EMPTY; 2], [PacketMetadata::EMPTY; 2]);
    let (mut rx, mut tx) = ([0; 256], [0; 128]);
    let mut socket = UdpSocket::new(stack, &mut rx_meta, &mut rx, &mut tx_meta, &mut tx);
    socket.bind(0).map_err(|e| format!("NTP: {e:?}"))?;
    for _ in 0..3 {
        // Resolved again each time, because the pool hands out other servers.
        let server = resolve(stack, TIME_SERVER).await?;
        let mut nonce = [0; 8];
        embassy_crypto::rng_fill_bytes(&mut nonce);
        let nonce = u64::from_be_bytes(nonce);
        let asked = Instant::now();
        if socket.send_to(&ntp::request(nonce), (server, 123)).await.is_err() {
            continue;
        }
        let answer = async {
            let mut packet = [0; 128];
            loop {
                if let Ok((n, _)) = socket.recv_from(&mut packet).await
                    && let Some(time) = ntp::parse(&packet[..n], nonce)
                {
                    break time;
                }
            }
        };
        if let Ok(time) = with_timeout(ANSWER, answer).await {
            // The answer spent about half of the round trip on its way.
            let travel = asked.elapsed().as_micros() as i64 / 2;
            clock::set_micros(time + travel);
            return Ok(());
        }
    }
    Err("No answer from the time server".into())
}

async fn load(stack: Stack<'_>, mut url: String) -> Result<Schedule, String> {
    for _ in 0..REDIRECTS {
        let target = http::Url::parse(&url).map_err(|e| e.to_string())?;
        let address = resolve(stack, target.host).await?;
        let (mut rx, mut tx) = (vec![0; 8 * 1024], vec![0; 2 * 1024]);
        let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
        socket.set_timeout(Some(Duration::from_secs(15)));
        let connected = socket.connect((address, http::PORT)).await;
        connected.map_err(|_| format!("{} does not answer", target.host))?;

        let (mut feed, mut size) = (Feed::default(), 0);
        let result = http::get::<Clock, _>(socket, &target, |part, total| {
            feed.push(part);
            size += part.len();
            // Only for show, so a slow screen may miss some.
            let _ = NEWS.try_send(News::Loading(size, total));
        });
        match result.await {
            Ok(()) => {
                log::info!("[net] {size} bytes");
                return feed.finish().map_err(|e| e.to_string());
            }
            Err(http::Error::Redirect(to)) => url = to,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("Too many redirects".into())
}
