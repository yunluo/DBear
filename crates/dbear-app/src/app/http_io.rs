//! Minimal HTTP/1.1 client used by the AI assistant.
//!
//! The project builds offline and already links `rustls` / `tokio-rustls` / `webpki-roots`
//! through the database drivers, so the provider client speaks HTTP/1.1 directly instead of
//! pulling another high-level HTTP crate into the tree. It supports `http://` and `https://`,
//! `Content-Length` and `Transfer-Encoding: chunked` bodies, and reading SSE lines while the
//! response is still streaming.

use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf,
};
use tokio::net::TcpStream;

/// A parsed provider/base URL: always an http(s) URL with a host and an absolute path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedUrl {
    pub(crate) https: bool,
    pub(crate) host: String,
    pub(crate) port: u16,
    /// Value for the `Host` header (host plus a non-default port).
    pub(crate) host_header: String,
    /// Path plus optional query, starting with `/`.
    pub(crate) path: String,
}

/// Parse an absolute `http://` or `https://` URL. Fragments are ignored; a URL missing a
/// scheme or host is rejected with a user-facing message.
pub(crate) fn parse_url(input: &str) -> Result<ParsedUrl, String> {
    let text = input.trim();
    let (https, rest) = if let Some(rest) = text.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = text.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err("the URL must start with http:// or https://".to_string());
    };
    if rest.is_empty() {
        return Err("the URL has no host".to_string());
    }
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(index) => {
            let (before, after) = rest.split_at(index);
            let path = if after.starts_with('/') {
                let path = after.split('#').next().unwrap_or(after);
                path.to_string()
            } else {
                let path = after.split('#').next().unwrap_or(after);
                format!("/{path}")
            };
            (before, path)
        }
        None => (rest, "/".to_string()),
    };
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if authority.is_empty() {
        return Err("the URL has no host".to_string());
    }

    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        // IPv6 literal: `[::1]:8080`.
        let Some(end) = rest.find(']') else {
            return Err("the URL has an invalid IPv6 host".to_string());
        };
        let host = rest[..end].to_string();
        let tail = &rest[end + 1..];
        let port = if let Some(port) = tail.strip_prefix(':') {
            port.parse::<u16>()
                .map_err(|_| "the URL has an invalid port".to_string())?
        } else if tail.is_empty() {
            if https { 443 } else { 80 }
        } else {
            return Err("the URL has an invalid host".to_string());
        };
        (host, port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') => {
                if host.is_empty() {
                    return Err("the URL has no host".to_string());
                }
                let port = port
                    .parse::<u16>()
                    .map_err(|_| "the URL has an invalid port".to_string())?;
                (host.to_string(), port)
            }
            _ => (authority.to_string(), if https { 443 } else { 80 }),
        }
    };
    if port == 0 {
        return Err("the URL has an invalid port".to_string());
    }
    let host_header = if (https && port == 443) || (!https && port == 80) {
        if host.contains(':') {
            format!("[{host}]")
        } else {
            host.clone()
        }
    } else if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    Ok(ParsedUrl {
        https,
        host,
        port,
        host_header,
        path,
    })
}

/// One HTTP response whose body can be read incrementally.
pub(crate) struct HttpResponse {
    pub(crate) status: u16,
    pub(crate) content_type: String,
    /// The `Location` header of a redirect response (the update check reads GitHub's
    /// `/releases/latest` redirect without following it).
    pub(crate) location: Option<String>,
    /// The declared body length, when the response carries `Content-Length`.
    pub(crate) content_length: Option<u64>,
    body: BodyReader,
}

impl HttpResponse {
    pub(crate) fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Read the whole body as UTF-8, capped at `limit` bytes.
    pub(crate) async fn text(self, limit: usize) -> Result<String, String> {
        self.body.read_to_string(limit).await
    }

    /// Read the whole body as raw bytes, capped at `limit` bytes, reporting the bytes received so
    /// far and the declared total (from `Content-Length`, when sent) after every chunk.
    pub(crate) async fn bytes_with_progress<F>(
        mut self,
        limit: usize,
        mut progress: F,
    ) -> Result<Vec<u8>, String>
    where
        F: FnMut(u64, Option<u64>),
    {
        let expected = self.content_length;
        let mut out: Vec<u8> = Vec::new();
        progress(0, expected);
        loop {
            let start = self.body.pending_pos;
            if start < self.body.pending.len() {
                let remaining = self.body.pending.len() - start;
                if out.len().saturating_add(remaining) > limit {
                    return Err("the response is too large".to_string());
                }
                out.extend_from_slice(&self.body.pending[start..]);
                self.body.pending.clear();
                self.body.pending_pos = 0;
                progress(out.len() as u64, expected);
            }
            if !self.body.fill_guarded().await? {
                break;
            }
        }
        Ok(out)
    }

    /// Fail the body reads when the server goes silent for `seconds` — a stalled transfer must
    /// end in an error the update UI can show, not a permanent Checking/Downloading state.
    pub(crate) fn with_body_idle_timeout(mut self, seconds: u64) -> Self {
        self.body.idle_timeout = Some(seconds);
        self
    }

    /// Read one decoded body line (without its line break). `Ok(None)` is EOF.
    pub(crate) async fn line(&mut self, limit: usize) -> Result<Option<String>, String> {
        self.body.read_line(limit).await
    }
}

enum NetStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for NetStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            NetStream::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            NetStream::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for NetStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            NetStream::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            NetStream::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            NetStream::Plain(stream) => Pin::new(stream).poll_flush(cx),
            NetStream::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            NetStream::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            NetStream::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    static CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    let built = CONFIG.get_or_init(|| {
        // rustls 0.23 needs a process-level CryptoProvider when several features are unified.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|error| format!("cannot configure TLS: {error}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        Ok(Arc::new(config))
    });
    built.clone()
}

async fn connect(url: &ParsedUrl, timeout: Duration) -> Result<NetStream, String> {
    let tcp = tokio::time::timeout(timeout, TcpStream::connect((url.host.as_str(), url.port)))
        .await
        .map_err(|_| format!("connection to {} timed out", url.host_header))?
        .map_err(|error| format!("cannot connect to {}: {error}", url.host_header))?;
    let _ = tcp.set_nodelay(true);
    if !url.https {
        return Ok(NetStream::Plain(tcp));
    }
    let config = tls_config()?;
    let connector = tokio_rustls::TlsConnector::from(config);
    let domain = rustls::pki_types::ServerName::try_from(url.host.clone())
        .map_err(|_| format!("invalid TLS server name: {}", url.host))?;
    let stream = tokio::time::timeout(timeout, connector.connect(domain, tcp))
        .await
        .map_err(|_| format!("TLS handshake with {} timed out", url.host_header))?
        .map_err(|error| format!("TLS handshake with {} failed: {error}", url.host_header))?;
    Ok(NetStream::Tls(Box::new(stream)))
}

/// Send an HTTP/1.1 request and parse the response head. The body remains available for
/// incremental reads. `headers` must not contain `Host`, `Content-Length`, `Connection` or
/// `Accept-Encoding` — this function supplies them.
pub(crate) async fn request(
    method: &str,
    url: &ParsedUrl,
    headers: &[(&str, String)],
    body: &[u8],
    connect_timeout: Duration,
    response_timeout: Duration,
) -> Result<HttpResponse, String> {
    let mut stream = connect(url, connect_timeout).await?;
    let mut head = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\nAccept-Encoding: identity\r\nConnection: close\r\n",
        url.path, url.host_header
    );
    for (name, value) in headers {
        head.push_str(name);
        head.push_str(": ");
        head.push_str(value);
        head.push_str("\r\n");
    }
    if !body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH") {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    tokio::time::timeout(connect_timeout, async {
        stream
            .write_all(head.as_bytes())
            .await
            .map_err(|error| format!("cannot write request: {error}"))?;
        if !body.is_empty() {
            stream
                .write_all(body)
                .await
                .map_err(|error| format!("cannot write request body: {error}"))?;
        }
        stream
            .flush()
            .await
            .map_err(|error| format!("cannot flush request: {error}"))
    })
    .await
    .map_err(|_| "sending the request timed out".to_string())??;

    let mut reader = BufReader::new(stream);
    let head = tokio::time::timeout(response_timeout, read_response_head(&mut reader))
        .await
        .map_err(|_| "waiting for the response timed out".to_string())??;
    let status = parse_status_line(&head.status_line)?;
    let content_type = head
        .headers
        .get("content-type")
        .cloned()
        .unwrap_or_default();
    let location = head.headers.get("location").cloned();
    let content_length = head
        .headers
        .get("content-length")
        .map(|length| {
            length
                .trim()
                .parse::<u64>()
                .map_err(|_| "the response has an invalid Content-Length".to_string())
        })
        .transpose()?;
    let chunked = head
        .headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
    let mode = if method == "HEAD" || status == 204 || status == 304 {
        BodyMode::Length(0)
    } else if chunked {
        BodyMode::Chunked(ChunkState::Size)
    } else if let Some(length) = content_length {
        BodyMode::Length(length)
    } else {
        BodyMode::Close
    };
    Ok(HttpResponse {
        status,
        content_type,
        location,
        content_length,
        body: BodyReader {
            reader,
            mode,
            pending: Vec::new(),
            pending_pos: 0,
            eof: false,
            total: 0,
            // No idle guard by default: the AI stream may legitimately pause for a long
            // stretch between tokens. The updater opts in per request.
            idle_timeout: None,
        },
    })
}

struct ResponseHead {
    status_line: String,
    headers: std::collections::HashMap<String, String>,
}

async fn read_response_head<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<ResponseHead, String> {
    let mut line = Vec::new();
    let mut status_line = None;
    let mut headers = std::collections::HashMap::new();
    let mut total = 0usize;
    loop {
        line.clear();
        let read = reader
            .read_until(b'\n', &mut line)
            .await
            .map_err(|error| format!("cannot read response: {error}"))?;
        if read == 0 {
            return Err("the server closed the connection before responding".to_string());
        }
        total += read;
        if total > 64 * 1024 {
            return Err("the response headers are too large".to_string());
        }
        let text = String::from_utf8_lossy(&line);
        let trimmed = text.trim_end_matches(['\r', '\n']);
        if status_line.is_none() {
            status_line = Some(trimmed.to_string());
            continue;
        }
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    Ok(ResponseHead {
        status_line: status_line.unwrap_or_default(),
        headers,
    })
}

fn parse_status_line(line: &str) -> Result<u16, String> {
    let mut parts = line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err("the server did not return an HTTP response".to_string());
    }
    parts
        .next()
        .ok_or_else(|| "the response status line is missing a status code".to_string())?
        .parse::<u16>()
        .map_err(|_| "the response has an invalid status code".to_string())
}

enum ChunkState {
    Size,
    Data(u64),
    DataCrlf,
    Trailers,
}

enum BodyMode {
    Length(u64),
    Chunked(ChunkState),
    Close,
}

struct BodyReader {
    reader: BufReader<NetStream>,
    mode: BodyMode,
    pending: Vec<u8>,
    pending_pos: usize,
    eof: bool,
    total: usize,
    /// Body idle guard in seconds: a read that sees no bytes for this long fails instead of
    /// hanging the caller (the updater's Checking/Downloading state has no other way out).
    idle_timeout: Option<u64>,
}

const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

impl BodyReader {
    fn compact(&mut self) {
        if self.pending_pos > 0 {
            self.pending.drain(..self.pending_pos);
            self.pending_pos = 0;
        }
    }

    /// Read more decoded body bytes into `pending`; returns `false` at EOF.
    async fn fill(&mut self) -> Result<bool, String> {
        if self.eof {
            return Ok(false);
        }
        loop {
            // Move the state out while reading so `self.reader` / `self.push_bytes` can be
            // borrowed independently; every non-error path puts it back.
            let mut mode = std::mem::replace(&mut self.mode, BodyMode::Close);
            let step: Result<Option<bool>, String> =
                match &mut mode {
                    BodyMode::Length(remaining) => {
                        if *remaining == 0 {
                            self.eof = true;
                            Ok(Some(false))
                        } else {
                            let want = (*remaining).min(16384) as usize;
                            let mut buf = vec![0u8; want];
                            let read =
                                self.reader.read(&mut buf).await.map_err(|error| {
                                    format!("cannot read response body: {error}")
                                })?;
                            if read == 0 {
                                Err("the response body ended early".to_string())
                            } else {
                                *remaining -= read as u64;
                                self.push_bytes(&buf[..read])?;
                                Ok(Some(true))
                            }
                        }
                    }
                    BodyMode::Close => {
                        let mut buf = [0u8; 8192];
                        let read = self
                            .reader
                            .read(&mut buf)
                            .await
                            .map_err(|error| format!("cannot read response body: {error}"))?;
                        if read == 0 {
                            self.eof = true;
                            Ok(Some(false))
                        } else {
                            self.push_bytes(&buf[..read])?;
                            Ok(Some(true))
                        }
                    }
                    BodyMode::Chunked(state) => match state {
                        ChunkState::Size => {
                            let mut line = Vec::new();
                            let read =
                                self.reader.read_until(b'\n', &mut line).await.map_err(
                                    |error| format!("cannot read chunk header: {error}"),
                                )?;
                            if read == 0 {
                                Err("the chunked response ended early".to_string())
                            } else {
                                let text = String::from_utf8_lossy(&line);
                                let size_text = text.trim().split(';').next().unwrap_or("").trim();
                                let size = u64::from_str_radix(size_text, 16).map_err(|_| {
                                    "the chunked response has an invalid chunk size".to_string()
                                })?;
                                *state = if size == 0 {
                                    ChunkState::Trailers
                                } else {
                                    ChunkState::Data(size)
                                };
                                Ok(None)
                            }
                        }
                        ChunkState::Data(remaining) => {
                            let want = (*remaining).min(16384) as usize;
                            let mut buf = vec![0u8; want];
                            let read = self
                                .reader
                                .read(&mut buf)
                                .await
                                .map_err(|error| format!("cannot read chunk data: {error}"))?;
                            if read == 0 {
                                Err("the chunked response ended early".to_string())
                            } else {
                                *remaining -= read as u64;
                                self.push_bytes(&buf[..read])?;
                                if *remaining == 0 {
                                    *state = ChunkState::DataCrlf;
                                }
                                Ok(Some(true))
                            }
                        }
                        ChunkState::DataCrlf => {
                            let mut crlf = [0u8; 2];
                            self.reader.read_exact(&mut crlf).await.map_err(|error| {
                                format!("cannot read chunk terminator: {error}")
                            })?;
                            *state = ChunkState::Size;
                            Ok(None)
                        }
                        ChunkState::Trailers => {
                            let mut line = Vec::new();
                            let read =
                                self.reader.read_until(b'\n', &mut line).await.map_err(
                                    |error| format!("cannot read chunk trailer: {error}"),
                                )?;
                            if read == 0 {
                                self.eof = true;
                                Ok(Some(false))
                            } else if String::from_utf8_lossy(&line).trim().is_empty() {
                                self.eof = true;
                                Ok(Some(false))
                            } else {
                                Ok(None)
                            }
                        }
                    },
                };
            let done = step?;
            self.mode = mode;
            if let Some(value) = done {
                return Ok(value);
            }
        }
    }

    /// `fill` guarded by the response's body idle timeout: a server that stops sending bytes
    /// mid-body fails the read instead of hanging the caller forever. `None` keeps the old
    /// unbounded behaviour (the AI stream may legitimately pause between tokens).
    async fn fill_guarded(&mut self) -> Result<bool, String> {
        match self.idle_timeout {
            Some(seconds) => {
                match tokio::time::timeout(std::time::Duration::from_secs(seconds), self.fill())
                    .await
                {
                    Ok(result) => result,
                    Err(_) => Err(format!(
                        "the transfer stalled: no data for {seconds} seconds"
                    )),
                }
            }
            None => self.fill().await,
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.total = self.total.saturating_add(bytes.len());
        if self.total > MAX_BODY_BYTES {
            return Err("the response body is too large".to_string());
        }
        self.pending.extend_from_slice(bytes);
        Ok(())
    }

    async fn read_line(&mut self, limit: usize) -> Result<Option<String>, String> {
        loop {
            if let Some(offset) = self.pending[self.pending_pos..]
                .iter()
                .position(|&byte| byte == b'\n')
            {
                let end = self.pending_pos + offset;
                let mut line = self.pending[self.pending_pos..end].to_vec();
                self.pending_pos = end + 1;
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.len() > limit {
                    return Err("a response line is too long".to_string());
                }
                if self.pending_pos >= self.pending.len() {
                    self.pending.clear();
                    self.pending_pos = 0;
                } else if self.pending_pos > 8192 {
                    self.compact();
                }
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            let more = self.fill().await?;
            if !more {
                if self.pending_pos < self.pending.len() {
                    let mut line = self.pending[self.pending_pos..].to_vec();
                    self.pending.clear();
                    self.pending_pos = 0;
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    if line.len() > limit {
                        return Err("a response line is too long".to_string());
                    }
                    return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
                }
                return Ok(None);
            }
        }
    }

    async fn read_to_string(mut self, limit: usize) -> Result<String, String> {
        let mut out = Vec::new();
        loop {
            if self.pending_pos < self.pending.len() {
                let chunk = &self.pending[self.pending_pos..];
                if out.len() + chunk.len() > limit {
                    return Err("the response is too large".to_string());
                }
                out.extend_from_slice(chunk);
                self.pending.clear();
                self.pending_pos = 0;
            }
            if !self.fill_guarded().await? {
                break;
            }
        }
        if out.len() > limit {
            return Err("the response is too large".to_string());
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http_and_https_urls_with_ports_and_paths() {
        let url = parse_url("https://api.openai.com/v1").expect("url");
        assert!(url.https);
        assert_eq!(url.host, "api.openai.com");
        assert_eq!(url.port, 443);
        assert_eq!(url.host_header, "api.openai.com");
        assert_eq!(url.path, "/v1");

        let url = parse_url("http://127.0.0.1:47821/v1/responses?x=1#frag").expect("url");
        assert!(!url.https);
        assert_eq!(url.host, "127.0.0.1");
        assert_eq!(url.port, 47821);
        assert_eq!(url.host_header, "127.0.0.1:47821");
        assert_eq!(url.path, "/v1/responses?x=1");

        let url = parse_url("https://example.com:8443").expect("url");
        assert_eq!(url.host_header, "example.com:8443");
        assert_eq!(url.path, "/");

        assert!(parse_url("api.openai.com/v1").is_err());
        assert!(parse_url("ftp://example.com").is_err());
        assert!(parse_url("https://example.com:99999").is_err());
    }
}
