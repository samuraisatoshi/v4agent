use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

use crate::error::StreamError;
use crate::index::ByteRangeSource;

const MAX_REDIRECTS: usize = 5;

#[derive(Clone)]
struct ParsedHttpUrl {
    is_tls: bool,
    server_name: String,
    host_header: String,
    connect_addr: String,
    path: String,
}

#[allow(deprecated)]
fn tls_client_config() -> &'static Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG.get_or_init(|| {
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("valid TLS protocol versions")
            .with_root_certificates(root_store)
            .with_no_client_auth();
        Arc::new(cfg)
    })
}

fn parse_http_url(url: &str) -> Result<ParsedHttpUrl, StreamError> {
    let (is_tls, default_port, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, 443u16, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, 80u16, r)
    } else {
        return Err(StreamError::Http(
            "only http:// and https:// URLs are supported".to_string(),
        ));
    };

    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(StreamError::Http("empty host in URL".to_string()));
    }

    let (server_name, connect_addr) = if authority.starts_with('[') {
        let close = authority
            .find(']')
            .ok_or_else(|| StreamError::Http("malformed IPv6 host in URL".to_string()))?;
        let host = &authority[1..close];
        if host.is_empty() {
            return Err(StreamError::Http("empty IPv6 host in URL".to_string()));
        }
        let after = &authority[close + 1..];
        let addr = if after.starts_with(':') && after.len() > 1 {
            authority.to_string()
        } else if after.is_empty() {
            format!("[{host}]:{default_port}")
        } else {
            return Err(StreamError::Http("malformed authority in URL".to_string()));
        };
        (host.to_string(), addr)
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if host.is_empty() || port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(StreamError::Http("invalid host:port in URL".to_string()));
        }
        (host.to_string(), authority.to_string())
    } else {
        (authority.to_string(), format!("{authority}:{default_port}"))
    };

    Ok(ParsedHttpUrl {
        is_tls,
        server_name,
        host_header: authority.to_string(),
        connect_addr,
        path: path.to_string(),
    })
}

pub fn parse_range_url_info(url: &str) -> Result<(bool, String, String), StreamError> {
    let parsed = parse_http_url(url)?;
    Ok((parsed.is_tls, parsed.connect_addr, parsed.path))
}

fn resolve_redirect(current: &ParsedHttpUrl, location: &str) -> Result<ParsedHttpUrl, StreamError> {
    let loc = location.trim();
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return parse_http_url(loc);
    }
    if loc.starts_with('/') {
        let mut next = current.clone();
        next.path = loc.to_string();
        return Ok(next);
    }
    let mut next = current.clone();
    let base_dir = match current.path.rfind('/') {
        Some(idx) => &current.path[..=idx],
        None => "/",
    };
    next.path = format!("{base_dir}{loc}");
    Ok(next)
}

fn sanitize_headers_for_redirect(
    current: &ParsedHttpUrl,
    next: &ParsedHttpUrl,
    headers: &[(String, String)],
) -> Vec<(String, String)> {
    let same_origin = current.is_tls == next.is_tls && current.connect_addr == next.connect_addr;
    headers
        .iter()
        .filter(|(k, _)| same_origin || !k.trim().eq_ignore_ascii_case("authorization"))
        .cloned()
        .collect()
}

fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn format_extra_headers(headers: &[(String, String)]) -> String {
    let mut out = String::new();
    for (k, v) in headers {
        let _ = write!(out, "{k}: {v}\r\n");
    }
    out
}

enum TransportStream {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Read for TransportStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(s) => s.read(buf),
        }
    }
}

impl Write for TransportStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}

fn open_transport(
    parsed: &ParsedHttpUrl,
    tls_config: &Arc<ClientConfig>,
) -> Result<TransportStream, StreamError> {
    let tcp = TcpStream::connect(&parsed.connect_addr)?;
    if !parsed.is_tls {
        return Ok(TransportStream::Plain(tcp));
    }
    let server_name = ServerName::try_from(parsed.server_name.clone())
        .map_err(|_| StreamError::Http(format!("invalid TLS server name: {}", parsed.server_name)))?;
    let conn = ClientConnection::new(Arc::clone(tls_config), server_name)
        .map_err(|e| StreamError::Http(format!("TLS session creation failed: {e}")))?;
    Ok(TransportStream::Tls(Box::new(StreamOwned::new(conn, tcp))))
}

fn read_http_headers<R: BufRead>(
    reader: &mut R,
) -> Result<(u16, Option<u64>, Option<String>), StreamError> {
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
    let mut location = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let trimmed_name = name.trim();
            if trimmed_name.eq_ignore_ascii_case("content-length") {
                if let Ok(len) = value.trim().parse::<u64>() {
                    content_length = Some(len);
                }
            } else if trimmed_name.eq_ignore_ascii_case("location") {
                location = Some(value.trim().to_string());
            }
        }
    }
    Ok((status, content_length, location))
}

pub struct HttpRangeSource {
    parsed: ParsedHttpUrl,
    headers: Vec<(String, String)>,
    tls_config: Arc<ClientConfig>,
    total_len: u64,
    requests_made: AtomicU64,
    bytes_fetched: AtomicU64,
}

impl HttpRangeSource {
    pub fn connect(url: &str) -> Result<Self, StreamError> {
        Self::connect_with_headers(url, Vec::new())
    }

    pub fn connect_with_headers(
        url: &str,
        headers: Vec<(String, String)>,
    ) -> Result<Self, StreamError> {
        Self::connect_with_tls_config(url, headers, Arc::clone(tls_client_config()))
    }

    pub fn connect_with_tls_config(
        url: &str,
        headers: Vec<(String, String)>,
        tls_config: Arc<ClientConfig>,
    ) -> Result<Self, StreamError> {
        let mut cur_url = parse_http_url(url)?;
        let mut cur_headers = headers;

        for _ in 0..=MAX_REDIRECTS {
            let mut stream = open_transport(&cur_url, &tls_config)?;
            let extra = format_extra_headers(&cur_headers);
            let req = format!(
                "HEAD {} HTTP/1.1\r\nHost: {}\r\n{}Connection: close\r\n\r\n",
                cur_url.path, cur_url.host_header, extra
            );
            stream.write_all(req.as_bytes())?;
            stream.flush()?;

            let mut reader = BufReader::new(stream);
            let (status, content_length, location) = read_http_headers(&mut reader)?;
            if is_redirect_status(status) {
                let loc = location.ok_or_else(|| {
                    StreamError::Http(format!("redirect {status} without Location header"))
                })?;
                let next_url = resolve_redirect(&cur_url, &loc)?;
                cur_headers = sanitize_headers_for_redirect(&cur_url, &next_url, &cur_headers);
                cur_url = next_url;
                continue;
            }
            if status != 200 && status != 206 {
                return Err(StreamError::Http(format!(
                    "HEAD {} failed with status {status}",
                    cur_url.path
                )));
            }
            let total_len = content_length
                .ok_or_else(|| StreamError::Http("missing Content-Length on HEAD".to_string()))?;

            return Ok(Self {
                parsed: cur_url,
                headers: cur_headers,
                tls_config,
                total_len,
                requests_made: AtomicU64::new(0),
                bytes_fetched: AtomicU64::new(0),
            });
        }

        Err(StreamError::Http("too many HTTP redirects on HEAD".to_string()))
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

        let mut cur_url = self.parsed.clone();
        let mut cur_headers = self.headers.clone();

        for _ in 0..=MAX_REDIRECTS {
            let mut stream = open_transport(&cur_url, &self.tls_config)?;
            let extra = format_extra_headers(&cur_headers);
            let req = format!(
                "GET {} HTTP/1.1\r\nHost: {}\r\nRange: bytes={}-{}\r\n{}Connection: close\r\n\r\n",
                cur_url.path, cur_url.host_header, offset, end_inclusive, extra
            );
            stream.write_all(req.as_bytes())?;
            stream.flush()?;

            let mut reader = BufReader::new(stream);
            let (status, _, location) = read_http_headers(&mut reader)?;
            if is_redirect_status(status) {
                let loc = location.ok_or_else(|| {
                    StreamError::Http(format!("redirect {status} without Location header"))
                })?;
                let next_url = resolve_redirect(&cur_url, &loc)?;
                cur_headers = sanitize_headers_for_redirect(&cur_url, &next_url, &cur_headers);
                cur_url = next_url;
                continue;
            }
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
            return Ok(buf);
        }

        Err(StreamError::Http("too many HTTP redirects on GET range".to_string()))
    }
}
