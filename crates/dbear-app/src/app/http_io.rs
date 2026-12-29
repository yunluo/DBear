//! Minimal HTTP/1.1 client used by the AI assistant and the update checker.
//!
//! The project builds offline and already links `rustls` / `tokio-rustls` / `webpki-roots`
//! through the database drivers, so the provider client speaks HTTP/1.1 directly instead of
//! pulling another high-level HTTP crate into the tree. It supports `http://` and `https://`,
//! `Content-Length` and `Transfer-Encoding: chunked` bodies, and reading SSE lines while the
//! response is still streaming. HTTP proxies configured through the standard environment
//! variables (`https_proxy` / `HTTPS_PROXY` / `http_proxy` / `HTTP_PROXY` / `ALL_PROXY`,
//! with `NO_PROXY` exceptions) are used transparently: plain HTTP requests carry absolute
//! request lines and HTTPS goes through a CONNECT tunnel.

use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine as _;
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

/// An HTTP proxy resolved from the environment for one request.
struct ProxyConfig {
    host: String,
    port: u16,
    /// Ready `Basic …` value for the `Proxy-Authorization` header, from a
    /// `http://user:pass@proxy` URL.
    auth_header: Option<String>,
}

impl ProxyConfig {
    /// `host:port` with IPv6 literals bracketed, for error messages.
    fn display(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// Parse a `http://[user:pass@]host[:port]` proxy URL. Any other scheme (for example
/// `socks5://`) is rejected so the caller falls back to a direct connection.
fn parse_proxy(raw: &str) -> Result<ProxyConfig, ()> {
    let text = raw.trim();
    if text.len() < "http://".len() || !text[..7].eq_ignore_ascii_case("http://") {
        return Err(());
    }
    let rest = &text[7..];
    if rest.is_empty() {
        return Err(());
    }
    // Credentials end at the last `@`; the authority itself never carries one.
    let (userinfo, authority) = match rest.rsplit_once('@') {
        Some((userinfo, authority)) if !authority.is_empty() => (Some(userinfo), authority),
        _ => (None, rest),
    };
    let (host, port) = parse_proxy_authority(authority)?;
    let auth_header = userinfo.map(|info| {
        let (user, pass) = info.split_once(':').unwrap_or((info, ""));
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"))
        )
    });
    Ok(ProxyConfig {
        host,
        port,
        auth_header,
    })
}

/// Parse the `host[:port]` authority of a proxy URL; an omitted port means 80.
fn parse_proxy_authority(authority: &str) -> Result<(String, u16), ()> {
    if let Some(rest) = authority.strip_prefix('[') {
        // IPv6 literal: `[::1]:8080`.
        let Some((host, tail)) = rest.split_once(']') else {
            return Err(());
        };
        if host.is_empty() {
            return Err(());
        }
        let port = match tail.strip_prefix(':') {
            Some(port) => port.parse::<u16>().map_err(|_| ())?,
            None if tail.is_empty() => 80,
            None => return Err(()),
        };
        if port == 0 {
            return Err(());
        }
        return Ok((host.to_string(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) => {
            if host.is_empty() {
                return Err(());
            }
            let port = port.parse::<u16>().map_err(|_| ())?;
            if port == 0 {
                return Err(());
            }
            Ok((host.to_string(), port))
        }
        None if authority.is_empty() => Err(()),
        None => Ok((authority.to_string(), 80)),
    }
}

/// Match a `NO_PROXY` entry list: `*`, exact hosts (case-insensitive), `example.com`
/// suffix forms (a leading dot is optional) and optional `:port` qualifications.
fn no_proxy_matches(host: &str, port: u16, raw: &str) -> bool {
    for entry in raw.split(',') {
        let entry = entry.trim();
        if entry == "*" {
            return true;
        }
        if entry.is_empty() {
            continue;
        }
        let (pattern, pattern_port) = proxy_entry_pattern(entry);
        if let Some(pattern_port) = pattern_port {
            if pattern_port != port {
                continue;
            }
        }
        let pattern = pattern.strip_prefix('.').unwrap_or(pattern);
        let host_bytes = host.as_bytes();
        let pattern_bytes = pattern.as_bytes();
        if host_bytes.eq_ignore_ascii_case(pattern_bytes) {
            return true;
        }
        // Suffix match on a dot boundary: `example.com` matches `sub.example.com`
        // but not `notexample.com`.
        if host_bytes.len() > pattern_bytes.len()
            && host_bytes[host_bytes.len() - pattern_bytes.len() - 1] == b'.'
            && host_bytes[host_bytes.len() - pattern_bytes.len()..]
                .eq_ignore_ascii_case(pattern_bytes)
        {
            return true;
        }
    }
    false
}

/// Split a `NO_PROXY` entry into its host pattern and optional port. A bare IPv6 literal
/// (several colons, no brackets) is a host, not `host:port`.
fn proxy_entry_pattern(entry: &str) -> (&str, Option<u16>) {
    if let Some(rest) = entry.strip_prefix('[') {
        if let Some((v6, tail)) = rest.split_once(']') {
            let port = tail
                .strip_prefix(':')
                .and_then(|text| text.parse::<u16>().ok());
            match (port, tail.is_empty() || port.is_some()) {
                (Some(port), true) => return (v6, Some(port)),
                (None, true) => return (v6, None),
                _ => (),
            }
        }
        return (entry, None);
    }
    if entry.matches(':').count() > 1 {
        return (entry, None);
    }
    if let Some((host, port_text)) = entry.rsplit_once(':') {
        if let Ok(port) = port_text.parse::<u16>() {
            if !host.is_empty() {
                return (host, Some(port));
            }
        }
    }
    (entry, None)
}

/// Resolve the HTTP proxy for a target from the environment. `lookup` abstracts
/// `std::env::var` so tests can inject variables; scheme-specific variables win over
/// `ALL_PROXY`, lowercase spellings over uppercase (the curl convention). A value that
/// is not an `http://` proxy is skipped — the request connects directly.
fn proxy_for(
    host: &str,
    port: u16,
    https: bool,
    lookup: impl Fn(&str) -> Option<String>,
) -> Option<ProxyConfig> {
    if let Some(raw) = lookup("NO_PROXY").or_else(|| lookup("no_proxy")) {
        if no_proxy_matches(host, port, &raw) {
            return None;
        }
    }
    let names: &[&str] = if https {
        &["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"]
    } else {
        &["http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"]
    };
    let raw = names.iter().find_map(|name| lookup(name))?;
    parse_proxy(&raw).ok()
}

/// [`proxy_for`] against the real process environment; an empty value counts as unset.
fn proxy_for_env(url: &ParsedUrl) -> Option<ProxyConfig> {
    let read = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    };
    proxy_for(&url.host, url.port, url.https, read)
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

/// Connect a raw TCP stream to `host:port` under `timeout`; `display` names the peer in
/// error messages.
async fn tcp_connect(
    host: &str,
    port: u16,
    display: &str,
    timeout: Duration,
) -> Result<TcpStream, String> {
    let tcp = tokio::time::timeout(timeout, TcpStream::connect((host, port)))
        .await
        .map_err(|_| format!("connection to {display} timed out"))?
        .map_err(|error| format!("cannot connect to {display}: {error}"))?;
    let _ = tcp.set_nodelay(true);
    Ok(tcp)
}

/// Open a CONNECT tunnel to `url` through `proxy` over an already-connected TCP stream.
/// Returns the stream with the tunnel established; TLS (if any) runs on top afterwards.
async fn tunnel_via_proxy(
    proxy: &ProxyConfig,
    url: &ParsedUrl,
    mut tcp: TcpStream,
    timeout: Duration,
) -> Result<TcpStream, String> {
    // CONNECT always names the target with an explicit port.
    let authority = if url.host.contains(':') {
        format!("[{}]:{}", url.host, url.port)
    } else {
        format!("{}:{}", url.host, url.port)
    };
    let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(auth) = &proxy.auth_header {
        request.push_str("Proxy-Authorization: ");
        request.push_str(auth);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    let display = proxy.display();
    tokio::time::timeout(timeout, async {
        tcp.write_all(request.as_bytes())
            .await
            .map_err(|error| format!("cannot write the CONNECT request: {error}"))?;
        tcp.flush()
            .await
            .map_err(|error| format!("cannot flush the CONNECT request: {error}"))
    })
    .await
    .map_err(|_| format!("sending the CONNECT request to {display} timed out"))??;
    let status = tokio::time::timeout(timeout, read_connect_status(&mut tcp))
        .await
        .map_err(|_| format!("waiting for the CONNECT reply from {display} timed out"))??;
    if !(200..300).contains(&status) {
        return Err(format!(
            "the proxy {display} refused the tunnel to {}: HTTP {status}",
            url.host_header
        ));
    }
    Ok(tcp)
}

/// Read a CONNECT reply head byte by byte (so no buffered tunnel bytes are swallowed)
/// and return its status code.
async fn read_connect_status(tcp: &mut TcpStream) -> Result<u16, String> {
    let mut head = Vec::with_capacity(128);
    let mut byte = [0u8; 1];
    loop {
        tcp.read_exact(&mut byte)
            .await
            .map_err(|error| format!("cannot read the CONNECT reply: {error}"))?;
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
            break;
        }
        if head.len() > 16 * 1024 {
            return Err("the CONNECT reply is too large".to_string());
        }
    }
    let text = String::from_utf8_lossy(&head);
    let Some(status_text) = text.split_whitespace().nth(1) else {
        return Err("the CONNECT reply has no status code".to_string());
    };
    status_text
        .parse::<u16>()
        .map_err(|_| "the CONNECT reply has an invalid status code".to_string())
}

async fn connect(
    url: &ParsedUrl,
    timeout: Duration,
) -> Result<(NetStream, Option<ProxyConfig>), String> {
    let proxy = proxy_for_env(url);
    let (host, port, display) = match &proxy {
        Some(proxy) => (proxy.host.as_str(), proxy.port, proxy.display()),
        None => (url.host.as_str(), url.port, url.host_header.clone()),
    };
    let tcp = tcp_connect(host, port, &display, timeout).await?;
    if !url.https {
        return Ok((NetStream::Plain(tcp), proxy));
    }
    let tcp = match &proxy {
        Some(proxy) => tunnel_via_proxy(proxy, url, tcp, timeout).await?,
        None => tcp,
    };
    let config = tls_config()?;
    let connector = tokio_rustls::TlsConnector::from(config);
    let domain = rustls::pki_types::ServerName::try_from(url.host.clone())
        .map_err(|_| format!("invalid TLS server name: {}", url.host))?;
    let stream = tokio::time::timeout(timeout, connector.connect(domain, tcp))
        .await
        .map_err(|_| format!("TLS handshake with {} timed out", url.host_header))?
        .map_err(|error| format!("TLS handshake with {} failed: {error}", url.host_header))?;
    Ok((NetStream::Tls(Box::new(stream)), proxy))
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
    let (mut stream, proxy) = connect(url, connect_timeout).await?;
    // Through an HTTP proxy a plain-HTTP request line must carry the absolute URI; direct
    // connections and CONNECT tunnels (already in place for TLS) keep the origin form.
    let target = match (&proxy, url.https) {
        (Some(_), false) => format!("http://{}{}", url.host_header, url.path),
        _ => url.path.clone(),
    };
    let mut head = format!(
        "{method} {target} HTTP/1.1\r\nHost: {}\r\nAccept-Encoding: identity\r\nConnection: close\r\n",
        url.host_header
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

    mod proxy {
        use super::*;

        fn lookup<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
            move |name: &str| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            }
        }

        #[test]
        fn parses_proxy_urls_with_credentials_and_ports() {
            let proxy = parse_proxy("http://proxy.local:8080").expect("proxy");
            assert_eq!(proxy.host, "proxy.local");
            assert_eq!(proxy.port, 8080);
            assert_eq!(proxy.auth_header, None);

            let proxy = parse_proxy("http://user:pass@proxy.local").expect("proxy");
            assert_eq!(proxy.port, 80);
            assert_eq!(proxy.auth_header.as_deref(), Some("Basic dXNlcjpwYXNz"));

            let proxy = parse_proxy("http://user@proxy.local:3128").expect("proxy");
            assert_eq!(proxy.auth_header.as_deref(), Some("Basic dXNlcjo="));

            let proxy = parse_proxy("http://[::1]:8899").expect("proxy");
            assert_eq!(proxy.host, "::1");
            assert_eq!(proxy.port, 8899);

            assert!(parse_proxy("socks5://proxy.local:1080").is_err());
            assert!(parse_proxy("proxy.local:8080").is_err());
            assert!(parse_proxy("http://").is_err());
            assert!(parse_proxy("http://proxy.local:0").is_err());
            assert!(parse_proxy("http://proxy.local:word").is_err());
        }

        #[test]
        fn no_proxy_entries_match_exact_hosts_suffixes_and_ports() {
            assert!(no_proxy_matches("localhost", 80, "*"));
            assert!(no_proxy_matches("localhost", 80, "localhost,example.com"));
            assert!(no_proxy_matches("LOCALHOST", 80, "localhost"));
            assert!(no_proxy_matches("a.example.com", 443, ".example.com"));
            assert!(no_proxy_matches("example.com", 443, "example.com"));
            assert!(no_proxy_matches("sub.example.com", 443, "example.com"));
            assert!(no_proxy_matches("example.com", 8080, "example.com:8080"));
            assert!(!no_proxy_matches("example.com", 80, "example.com:8080"));
            assert!(!no_proxy_matches("notexample.com", 80, "example.com"));
            assert!(!no_proxy_matches("example.com", 80, "  "));
            assert!(no_proxy_matches("::1", 80, "::1,localhost"));
        }

        #[test]
        fn proxy_selection_prefers_scheme_variables_and_honours_no_proxy() {
            let read = lookup(&[("HTTPS_PROXY", "http://a:1"), ("all_proxy", "http://b:2")]);
            let proxy = proxy_for("example.com", 443, true, read).expect("https proxy");
            assert_eq!(proxy.host, "a");

            let read = lookup(&[("all_proxy", "http://b:2")]);
            let proxy = proxy_for("example.com", 443, true, read).expect("all proxy");
            assert_eq!(proxy.host, "b");

            let read = lookup(&[("HTTP_PROXY", "http://c:3"), ("ALL_PROXY", "http://b:2")]);
            let proxy = proxy_for("example.com", 80, false, read).expect("http proxy");
            assert_eq!(proxy.host, "c");

            let read = lookup(&[("HTTPS_PROXY", "http://a:1"), ("NO_PROXY", "example.com")]);
            assert!(proxy_for("example.com", 443, true, read).is_none());
            assert!(
                proxy_for(
                    "other.com",
                    443,
                    true,
                    lookup(&[("HTTPS_PROXY", "http://a:1"), ("NO_PROXY", "example.com")])
                )
                .is_some()
            );

            // A non-`http` proxy URL (for example `socks5://`) is skipped: direct connection.
            assert!(
                proxy_for(
                    "example.com",
                    443,
                    true,
                    lookup(&[("HTTPS_PROXY", "socks5://x:1080")])
                )
                .is_none()
            );
        }

        #[tokio::test]
        async fn plain_http_requests_go_through_the_proxy_with_an_absolute_line() {
            let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("proxy listener");
            let proxy_port = proxy_listener.local_addr().expect("addr").port();

            let proxy_server = tokio::spawn(async move {
                let (mut sock, _) = proxy_listener.accept().await.expect("accept");
                let request_line = read_one_line(&mut sock).await;
                // Drain the remaining request head.
                loop {
                    let line = read_one_line(&mut sock).await;
                    if line.trim().is_empty() {
                        break;
                    }
                }
                sock.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\nhi",
                )
                .await
                .expect("reply");
                request_line
            });

            // SAFETY: single-threaded test; no other test in this binary reads proxy variables.
            unsafe {
                std::env::set_var("HTTP_PROXY", format!("http://127.0.0.1:{proxy_port}"));
            }
            let url = parse_url("http://example.com/files?a=1").expect("url");
            let response = request(
                "GET",
                &url,
                &[],
                &[],
                std::time::Duration::from_secs(5),
                std::time::Duration::from_secs(5),
            )
            .await
            .expect("proxied request");
            let body = response.text(1024).await.expect("body");
            // SAFETY: see above.
            unsafe {
                std::env::remove_var("HTTP_PROXY");
            }
            let request_line = proxy_server.await.expect("proxy task");

            assert_eq!(body, "hi");
            assert_eq!(
                request_line.trim_end(),
                "GET http://example.com/files?a=1 HTTP/1.1"
            );
        }

        #[tokio::test]
        async fn connect_tunnels_send_the_authority_and_proxy_credentials() {
            for credentials in [None, Some(("user", "pass"))] {
                let auth_header = credentials.map(|(user, pass)| {
                    format!(
                        "Basic {}",
                        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"))
                    )
                });
                let proxy = ProxyConfig {
                    host: "proxy.local".to_string(),
                    port: 8080,
                    auth_header: auth_header.clone(),
                };

                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("listener");
                let port = listener.local_addr().expect("addr").port();
                let server = tokio::spawn(async move {
                    let (mut sock, _) = listener.accept().await.expect("accept");
                    let request_line = read_one_line(&mut sock).await;
                    let mut saw_auth: Option<String> = None;
                    loop {
                        let line = read_one_line(&mut sock).await;
                        if line.trim().is_empty() {
                            break;
                        }
                        if let Some(value) = line
                            .strip_prefix("Proxy-Authorization:")
                            .map(str::trim)
                            .map(str::to_string)
                        {
                            saw_auth = Some(value);
                        }
                    }
                    sock.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                        .await
                        .expect("reply");
                    (request_line, saw_auth)
                });

                let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .expect("tcp");
                let url = parse_url("https://example.com:8443/v1").expect("url");
                let tunnelled =
                    tunnel_via_proxy(&proxy, &url, tcp, std::time::Duration::from_secs(5)).await;
                let (request_line, saw_auth) = server.await.expect("server task");
                assert!(tunnelled.is_ok(), "tunnel must be established");
                assert_eq!(request_line.trim_end(), "CONNECT example.com:8443 HTTP/1.1");
                assert_eq!(saw_auth, auth_header);
            }
        }

        #[tokio::test]
        async fn a_proxy_refusal_surfaces_the_status_code() {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("listener");
            let port = listener.local_addr().expect("addr").port();
            tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.expect("accept");
                loop {
                    let line = read_one_line(&mut sock).await;
                    if line.trim().is_empty() {
                        break;
                    }
                }
                sock.write_all(b"HTTP/1.1 403 Denied\r\n\r\n")
                    .await
                    .expect("reply");
            });

            let proxy = parse_proxy("http://127.0.0.1:1").expect("proxy");
            let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .expect("tcp");
            let url = parse_url("https://example.com:8443/v1").expect("url");
            let error = tunnel_via_proxy(&proxy, &url, tcp, std::time::Duration::from_secs(5))
                .await
                .expect_err("the proxy refusal must fail the tunnel");
            assert!(
                error.contains("403"),
                "error must carry the status: {error}"
            );
        }

        async fn read_one_line(sock: &mut tokio::net::TcpStream) -> String {
            let mut line = Vec::new();
            let mut byte = [0u8; 1];
            loop {
                sock.read_exact(&mut byte).await.expect("read line");
                line.push(byte[0]);
                if line.ends_with(b"\r\n") || line.ends_with(b"\n") {
                    break;
                }
            }
            String::from_utf8_lossy(&line).into_owned()
        }
    }
}
