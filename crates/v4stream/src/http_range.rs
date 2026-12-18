use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::StreamError;
use crate::index::ByteRangeSource;

struct ParsedHttpUrl {
    host_header: String,
    connect_addr: String,
    path: String,
}

fn parse_http_url(url: &str) -> Result<ParsedHttpUrl, StreamError> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| StreamError::Http("only http:// URLs are supported".to_string()))?;
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(StreamError::Http("empty host in URL".to_string()));
    }
    let connect_addr = if authority.contains(':') {
        authority.to_string()
    } else {
        format!("{authority}:80")
    };
    Ok(ParsedHttpUrl {
        host_header: authority.to_string(),
        connect_addr,
        path: path.to_string(),
    })
}

fn read_http_headers<R: BufRead>(reader: &mut R) -> Result<(u16, Option<u64>), StreamError> {
    let mut status_line = String::new();
    if reader.read_line(&mut status_line)? == 0 {
        return Err(StreamError::Http("empty HTTP response".to_string()));
    }
    let mut parts = status_line.split_whitespace();
    let _proto = parts
        .next()
        .ok_or_else(|| StreamError::Http("malformed HTTP status line".to_string()))?;
    let status_str = parts
        .next()
        .ok_or_else(|| StreamError::Http("missing HTTP status code".to_string()))?;
    let status: u16 = status_str
        .parse()
        .map_err(|_| StreamError::Http(format!("invalid HTTP status: {status_str}")))?;

    let mut content_length = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                if let Ok(len) = value.trim().parse::<u64>() {
                    content_length = Some(len);
                }
            }
        }
    }
    Ok((status, content_length))
}

pub struct HttpRangeSource {
    parsed: ParsedHttpUrl,
    total_len: u64,
    requests_made: AtomicU64,
    bytes_fetched: AtomicU64,
}

impl HttpRangeSource {
    pub fn connect(url: &str) -> Result<Self, StreamError> {
        let parsed = parse_http_url(url)?;
        let mut stream = TcpStream::connect(&parsed.connect_addr)?;
        let req = format!(
            "HEAD {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            parsed.path, parsed.host_header
        );
        stream.write_all(req.as_bytes())?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let (status, content_length) = read_http_headers(&mut reader)?;
        if status != 200 && status != 206 {
            return Err(StreamError::Http(format!(
                "HEAD {} failed with status {status}",
                parsed.path
            )));
        }
        let total_len = content_length
            .ok_or_else(|| StreamError::Http("missing Content-Length on HEAD".to_string()))?;

        Ok(Self {
            parsed,
            total_len,
            requests_made: AtomicU64::new(0),
            bytes_fetched: AtomicU64::new(0),
        })
    }

    pub fn requests_made(&self) -> u64 {
        self.requests_made.load(Ordering::Relaxed)
    }

    pub fn bytes_fetched(&self) -> u64 {
        self.bytes_fetched.load(Ordering::Relaxed)
    }
}

impl ByteRangeSource for HttpRangeSource {
    fn total_len(&self) -> Result<u64, StreamError> {
        Ok(self.total_len)
    }

    fn read_range(&self, offset: u64, len: u64) -> Result<Vec<u8>, StreamError> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let end_inclusive = offset
            .checked_add(len - 1)
            .ok_or_else(|| StreamError::InvalidArgument("range overflow".to_string()))?;
        if end_inclusive >= self.total_len {
            return Err(StreamError::InvalidArgument(
                "HTTP range exceeds remote Content-Length".to_string(),
            ));
        }

        let mut stream = TcpStream::connect(&self.parsed.connect_addr)?;
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nRange: bytes={}-{}\r\nConnection: close\r\n\r\n",
            self.parsed.path, self.parsed.host_header, offset, end_inclusive
        );
        stream.write_all(req.as_bytes())?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        let (status, _) = read_http_headers(&mut reader)?;
        if status != 206 {
            return Err(StreamError::Http(format!(
                "expected 206 Partial Content for range {offset}-{end_inclusive}, got {status}"
            )));
        }

        let need = usize::try_from(len)
            .map_err(|_| StreamError::InvalidArgument("range exceeds platform size".to_string()))?;
        let mut buf = vec![0u8; need];
        reader.read_exact(&mut buf)?;

        self.requests_made.fetch_add(1, Ordering::Relaxed);
        self.bytes_fetched.fetch_add(len, Ordering::Relaxed);
        Ok(buf)
    }
}
