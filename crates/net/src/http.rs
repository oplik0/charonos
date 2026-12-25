//! A GET over TLS, handing the body on while it arrives.

use alloc::string::String;
use alloc::{format, vec};
use core::fmt;

use embedded_io_async::{Read, Write};
use embedded_tls::webpki::CertVerifier;
use embedded_tls::{Aes128GcmSha256, Certificate, TlsClock, TlsConfig, TlsConnection, TlsContext, TlsError};

/// Let's Encrypt's root, which signs for events.ccc.de and pretalx.com.
const ROOT: &[u8] = include_bytes!("../assets/isrg-root-x1.der");
/// Holds the server's own certificate.
const CERTIFICATE: usize = 4096;
/// The longest record a server may send.
const RECORD: usize = 16 * 1024 + 256;
const HEAD: usize = 8 * 1024;
const HEADERS: usize = 64;
pub const PORT: u16 = 443;

#[derive(Debug)]
pub enum Error {
    /// Only `https://` addresses are fetched.
    Url,
    Tls(TlsError),
    /// The server's answer makes no sense.
    Protocol,
    /// The answer ended early.
    Incomplete,
    Status(u16),
    Redirect(String),
}

impl From<TlsError> for Error {
    fn from(e: TlsError) -> Self {
        Self::Tls(e)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Url => f.write_str("Bad address"),
            Self::Tls(TlsError::InvalidCertificate) => f.write_str("Certificate refused"),
            Self::Tls(e) => write!(f, "TLS: {e:?}"),
            Self::Protocol => f.write_str("Bad answer"),
            Self::Incomplete => f.write_str("Answer cut off"),
            Self::Status(code) => write!(f, "Server says {code}"),
            Self::Redirect(to) => write!(f, "Moved to {to}"),
        }
    }
}

impl core::error::Error for Error {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Url<'a> {
    pub host: &'a str,
    /// Starts with a slash.
    pub path: &'a str,
}

impl<'a> Url<'a> {
    pub fn parse(url: &'a str) -> Result<Self, Error> {
        let rest = url.strip_prefix("https://").ok_or(Error::Url)?;
        let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let host_ok =
            !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b));
        // Anything else could end the request line early.
        let path_ok = path.bytes().all(|b| b.is_ascii_graphic());
        if !host_ok || !path_ok {
            return Err(Error::Url);
        }
        Ok(Self { host, path: if path.is_empty() { "/" } else { path } })
    }
}

enum Length {
    Known(usize),
    Chunked(Chunks),
    /// Until the server closes the connection.
    Open,
}

/// Takes the chunk framing out of a body.
#[derive(Default)]
struct Chunks {
    state: ChunkState,
    left: usize,
}

#[derive(Default, PartialEq)]
enum ChunkState {
    #[default]
    Size,
    /// The rest of a size line, which can hold extensions.
    SizeEnd,
    Data,
    DataEnd,
    Done,
}

impl Chunks {
    fn feed(&mut self, mut bytes: &[u8], body: &mut impl FnMut(&[u8])) -> Result<(), Error> {
        while let Some((&byte, rest)) = bytes.split_first() {
            match self.state {
                ChunkState::Size => {
                    if let Some(digit) = char::from(byte).to_digit(16) {
                        self.left = self.left.checked_mul(16).ok_or(Error::Protocol)? + digit as usize;
                    } else {
                        self.state = ChunkState::SizeEnd;
                        continue;
                    }
                }
                ChunkState::SizeEnd if byte == b'\n' => {
                    self.state = if self.left == 0 { ChunkState::Done } else { ChunkState::Data };
                }
                ChunkState::Data => {
                    let (data, after) = bytes.split_at(self.left.min(bytes.len()));
                    body(data);
                    self.left -= data.len();
                    if self.left == 0 {
                        self.state = ChunkState::DataEnd;
                    }
                    bytes = after;
                    continue;
                }
                ChunkState::DataEnd if byte == b'\n' => self.state = ChunkState::Size,
                ChunkState::SizeEnd | ChunkState::DataEnd => {}
                // Trailers mean nothing here.
                ChunkState::Done => return Ok(()),
            }
            bytes = rest;
        }
        Ok(())
    }
}

impl Length {
    fn feed(&mut self, bytes: &[u8], body: &mut impl FnMut(&[u8])) -> Result<(), Error> {
        match self {
            Self::Known(left) => {
                let bytes = &bytes[..bytes.len().min(*left)];
                *left -= bytes.len();
                body(bytes);
                Ok(())
            }
            Self::Chunked(chunks) => chunks.feed(bytes, body),
            Self::Open => {
                body(bytes);
                Ok(())
            }
        }
    }

    fn is_done(&self) -> bool {
        match self {
            Self::Known(left) => *left == 0,
            Self::Chunked(chunks) => chunks.state == ChunkState::Done,
            Self::Open => false,
        }
    }
}

/// Reads the status and headers. `None` if they are not complete yet.
fn parse_head(head: &[u8]) -> Result<Option<(usize, Length)>, Error> {
    let mut headers = [httparse::EMPTY_HEADER; HEADERS];
    let mut response = httparse::Response::new(&mut headers);
    let httparse::Status::Complete(end) = response.parse(head).map_err(|_| Error::Protocol)? else {
        return Ok(None);
    };
    let value = |name: &str| {
        let header = response.headers.iter().find(|h| h.name.eq_ignore_ascii_case(name))?;
        core::str::from_utf8(header.value).ok()
    };
    match response.code.ok_or(Error::Protocol)? {
        200 => {}
        301 | 302 | 303 | 307 | 308 => {
            return Err(Error::Redirect(value("location").ok_or(Error::Protocol)?.into()));
        }
        code => return Err(Error::Status(code)),
    }
    let length = if value("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        Length::Chunked(Chunks::default())
    } else if let Some(length) = value("content-length") {
        Length::Known(length.parse().map_err(|_| Error::Protocol)?)
    } else {
        Length::Open
    };
    Ok(Some((end, length)))
}

/// Fetches `url` over an open connection to its host on [`PORT`]. `body` gets
/// every part and, if the server said it, the size of the whole.
///
/// `Clock` has to know the time, or outdated certificates pass.
pub async fn get<Clock: TlsClock, S: Read + Write>(
    socket: S,
    url: &Url<'_>,
    mut body: impl FnMut(&[u8], Option<usize>),
) -> Result<(), Error> {
    let (mut read_buffer, mut write_buffer) = (vec![0; RECORD], vec![0; 2048]);
    let config = TlsConfig::new().with_server_name(url.host);
    let verifier = CertVerifier::<Aes128GcmSha256, Clock, CERTIFICATE>::new(Certificate::X509(ROOT));
    let mut tls = TlsConnection::<_, Aes128GcmSha256>::new(socket, &mut read_buffer, &mut write_buffer);
    tls.open(TlsContext::new(&config, verifier)).await?;

    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: charon\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
        url.path, url.host
    );
    tls.write_all(request.as_bytes()).await?;
    tls.flush().await?;

    let mut buffer = vec![0; HEAD];
    let mut filled = 0;
    let (mut length, total) = loop {
        let n = tls.read(&mut buffer[filled..]).await?;
        if n == 0 {
            return Err(Error::Incomplete);
        }
        filled += n;
        if let Some((end, mut length)) = parse_head(&buffer[..filled])? {
            let total = if let Length::Known(total) = length { Some(total) } else { None };
            length.feed(&buffer[end..filled], &mut |part: &[u8]| body(part, total))?;
            break (length, total);
        }
        if filled == HEAD {
            return Err(Error::Protocol);
        }
    };
    while !length.is_done() {
        match tls.read(&mut buffer).await {
            Ok(n) if n > 0 => length.feed(&buffer[..n], &mut |part: &[u8]| body(part, total))?,
            Ok(_) | Err(TlsError::ConnectionClosed) if matches!(length, Length::Open) => break,
            Ok(_) | Err(TlsError::ConnectionClosed) => return Err(Error::Incomplete),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn splits_addresses() {
        let url = Url::parse("https://a.example/x/?y=1").unwrap();
        assert_eq!((url.host, url.path), ("a.example", "/x/?y=1"));
        assert_eq!(Url::parse("https://a.example").unwrap().path, "/");
        for bad in [
            "http://a.example/",
            "https:///x",
            "https://a b/",
            "https://a/x y",
            "https://a/x\r\nHost: b",
            "https://u@a/",
        ] {
            assert!(Url::parse(bad).is_err(), "{bad}");
        }
    }

    /// Feeds an answer in pieces of every size, as records may cut it anywhere.
    fn read(answer: &[u8], piece: usize) -> Result<(Vec<u8>, bool), Error> {
        let mut out = Vec::new();
        let mut head = Vec::new();
        let mut length: Option<Length> = None;
        for bytes in answer.chunks(piece) {
            if let Some(length) = &mut length {
                length.feed(bytes, &mut |b| out.extend_from_slice(b))?;
                continue;
            }
            head.extend_from_slice(bytes);
            if let Some((end, mut found)) = parse_head(&head)? {
                found.feed(&head[end..], &mut |b| out.extend_from_slice(b))?;
                length = Some(found);
            }
        }
        Ok((out, length.is_some_and(|l| l.is_done())))
    }

    #[test]
    fn reads_every_kind_of_body() {
        let known = b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nhello world, not this";
        let chunked = b"HTTP/1.1 200 OK\r\ntransfer-encoding: Chunked\r\n\r\n6\r\nhello \r\n5;x=y\r\nworld\r\n0\r\n\r\n";
        let open = b"HTTP/1.1 200 OK\r\n\r\nhello world";
        for piece in 1..60 {
            assert_eq!(read(known, piece).unwrap(), (b"hello world".to_vec(), true));
            assert_eq!(read(chunked, piece).unwrap(), (b"hello world".to_vec(), true));
            assert_eq!(read(open, piece).unwrap(), (b"hello world".to_vec(), false));
        }
        let cut = &chunked[..chunked.len() - 5];
        assert!(!read(cut, 7).unwrap().1);
    }

    #[test]
    fn reports_failures() {
        let moved = b"HTTP/1.1 301 Moved\r\nLocation: https://b.example/\r\n\r\n";
        assert!(matches!(read(moved, 9), Err(Error::Redirect(to)) if to == "https://b.example/"));
        assert!(matches!(read(b"HTTP/1.1 404 No\r\n\r\n", 9), Err(Error::Status(404))));
        assert!(matches!(read(b"SSH-2.0-OpenSSH\r\n\r\n", 9), Err(Error::Protocol)));
        let huge = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffffff\r\n";
        assert!(matches!(read(huge, 9), Err(Error::Protocol)));
    }
}
