//! `cargo run -p badge-net --example fetch -- URL` loads a schedule with the
//! code the badge runs. With `NTP=host`, it asks for the time first.

use std::error::Error;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use badge_core::schedule::feed::Feed;
use badge_net::{http, ntp};
use embassy_crypto_rand as _;
use embedded_io_adapters::tokio_1::FromTokio;

struct Clock;

impl badge_net::TlsClock for Clock {
    fn now() -> Option<u64> {
        Some(SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    env_logger::init();
    if let Ok(host) = std::env::var("NTP") {
        let socket = tokio::net::UdpSocket::bind("0.0.0.0:0").await?;
        socket.send_to(&ntp::request(42), (host, 123)).await?;
        let mut answer = [0; 100];
        let n = socket.recv(&mut answer).await?;
        let own = SystemTime::now().duration_since(UNIX_EPOCH)?.as_micros() as i64;
        let time = ntp::parse(&answer[..n], 42).ok_or("bad NTP answer")?;
        println!("server time is {} ms ahead", (time - own) / 1000);
    }
    let Some(url) = std::env::args().nth(1) else { return Ok(()) };
    let url = http::Url::parse(&url)?;
    let start = Instant::now();
    let socket = tokio::net::TcpStream::connect((url.host, http::PORT)).await?;
    let (mut feed, mut size) = (Feed::default(), 0);
    http::get::<Clock, _>(FromTokio::new(socket), &url, |part, _| {
        size += part.len();
        feed.push(part);
    })
    .await?;
    let schedule = feed.finish()?;
    println!("{size} bytes, {} events of {} in {:?}", schedule.events.len(), schedule.year, start.elapsed());
    Ok(())
}
