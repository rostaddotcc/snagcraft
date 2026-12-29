//! Loopback HTTP server for in-app recording playback.
//!
//! WebKitGTK's GStreamer media player has no source element for Tauri's
//! `asset://` custom protocol (upstream: tauri-apps/tauri#3725), so a
//! `<video src="asset://…">` never plays — and on several WebKitGTK builds the
//! media player takes the web process down instead of failing the load, which
//! closes SnagCraft with no way back.
//!
//! A loopback HTTP URL is understood by every media backend and supports Range
//! requests (so the scrubber seeks properly), so the player asks this module for
//! a URL instead of calling `convertFileSrc`. The server:
//!
//! - binds `127.0.0.1:0` (kernel-picked port, nothing exposed on the network),
//! - only serves files the frontend registered — a URL carries an unguessable
//!   128-bit token, never a path, so a hostile page cannot read local files,
//! - answers `GET`/`HEAD` with `200`/`206`/`416` and single-range `Range`
//!   support, which is everything a `<video>` element asks for.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How many files the loopback server remembers at once. The Recent strip
/// shows a handful of clips, so a session that opens more than this is not a
/// real scenario; the table starts over instead of growing without bound.
const MAX_ENTRIES: usize = 64;
/// Copy size when streaming a file to the webview.
const CHUNK: usize = 64 * 1024;
/// Longest request head we accept — media players send tiny requests.
const MAX_HEAD: usize = 8 * 1024;

/// Extensions the server is willing to hand out. Anything else is a frontend
/// bug, and refusing here keeps the server from becoming a file reader.
const MEDIA_EXTS: &[&str] = &["mp4", "m4v", "mov", "webm", "mkv", "gif"];

/// Tauri-managed state: the server is started on the first playback request.
#[derive(Default)]
pub struct MediaState {
    server: Mutex<Option<Arc<Server>>>,
}

impl MediaState {
    /// The running loopback server, started on demand.
    fn server(&self) -> Result<Arc<Server>, String> {
        let mut slot = match self.server.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(server) = slot.as_ref() {
            return Ok(Arc::clone(server));
        }
        let server = Server::start()
            .map_err(|e| format!("could not start the loopback media server: {e}"))?;
        *slot = Some(Arc::clone(&server));
        Ok(server)
    }
}

struct Server {
    port: u16,
    tokens: Mutex<Tokens>,
}

/// Token → file and file → token, so opening the same clip twice reuses one URL
/// (the player would otherwise leak a new token per click).
#[derive(Default)]
struct Tokens {
    by_token: HashMap<String, PathBuf>,
    by_path: HashMap<PathBuf, String>,
}

impl Server {
    fn start() -> std::io::Result<Arc<Self>> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let server = Arc::new(Self {
            port,
            tokens: Mutex::new(Tokens::default()),
        });
        let accepting = Arc::clone(&server);
        std::thread::Builder::new()
            .name("snagcraft-media".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let server = Arc::clone(&accepting);
                    // A connection that cannot get a thread is dropped, not
                    // fatal: the media player retries on its next range request.
                    let _ = std::thread::Builder::new()
                        .name("snagcraft-media-conn".into())
                        .spawn(move || server.serve(stream));
                }
            })?;
        Ok(server)
    }

    /// Remember `file` and hand back the token that addresses it.
    fn register(&self, file: PathBuf) -> String {
        let mut tokens = match self.tokens.lock() {
            Ok(tokens) => tokens,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(token) = tokens.by_path.get(&file) {
            return token.clone();
        }
        if tokens.by_token.len() >= MAX_ENTRIES {
            tokens.by_token.clear();
            tokens.by_path.clear();
        }
        let token = random_token();
        tokens.by_token.insert(token.clone(), file.clone());
        tokens.by_path.insert(file, token.clone());
        token
    }

    fn resolve(&self, token: &str) -> Option<PathBuf> {
        let tokens = match self.tokens.lock() {
            Ok(tokens) => tokens,
            Err(poisoned) => poisoned.into_inner(),
        };
        tokens.by_token.get(token).cloned()
    }

    fn serve(&self, mut stream: TcpStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));
        let Some(request) = read_request(&mut stream) else {
            return;
        };
        let _ = answer(&mut stream, self, &request);
    }
}

/// What `media_url` hands the frontend: a loopback URL for one recording.
#[tauri::command]
pub fn media_url(state: tauri::State<'_, MediaState>, path: String) -> Result<String, String> {
    let file = canonical_media_file(&path)?;
    let server = state.server()?;
    let token = server.register(file);
    Ok(format!("http://127.0.0.1:{}/m/{token}", server.port))
}

/// Resolve `path` to a canonical file the server is allowed to hand out.
fn canonical_media_file(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("no file given".to_string());
    }
    let path = PathBuf::from(trimmed);
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("cannot resolve {}: {e}", path.display()))?;
    if !canonical.is_file() {
        return Err(format!("{} is not a file", canonical.display()));
    }
    let ext = canonical
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    if !MEDIA_EXTS.contains(&ext.as_str()) {
        return Err(format!(
            "{} is not a recording the player can open",
            canonical.display()
        ));
    }
    Ok(canonical)
}

/// 128 bits of hex. `/dev/urandom` when there is one; otherwise a mixed
/// nanosecond/pid value — the token only has to be unguessable to a web page,
/// and the fallback is only reached on platforms without a random device.
fn random_token() -> String {
    let mut bytes = [0u8; 16];
    #[cfg(unix)]
    {
        if let Ok(mut device) = std::fs::File::open("/dev/urandom") {
            let _ = device.read_exact(&mut bytes);
        }
    }
    if bytes.iter().all(|byte| *byte == 0) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mut state = nanos ^ ((std::process::id() as u128) << 64) ^ 0x9e37_79b9_7f4a_7c15;
        for byte in bytes.iter_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *byte = (state & 0xff) as u8;
        }
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

struct Request {
    method: String,
    target: String,
    range: Option<String>,
}

/// Read the request head (we never need a body: the player only GETs).
fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        head.extend_from_slice(&chunk[..read]);
        if head.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
        if head.len() > MAX_HEAD {
            return None;
        }
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let mut lines = text.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split(' ');
    let method = parts.next()?.to_ascii_uppercase();
    let target = parts.next()?.to_string();
    let mut range = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("range") {
                range = Some(value.trim().to_string());
            }
        }
    }
    Some(Request {
        method,
        target,
        range,
    })
}

/// The token out of `/m/<token>` (a query string is tolerated and ignored).
fn token_from_target(target: &str) -> Option<&str> {
    let path = target.split('?').next()?;
    let token = path.strip_prefix("/m/")?;
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(token)
}

fn answer(stream: &mut TcpStream, server: &Server, request: &Request) -> std::io::Result<()> {
    if request.method != "GET" && request.method != "HEAD" {
        return write_headers(
            stream,
            "405 Method Not Allowed",
            &[("Allow", "GET, HEAD".to_string())],
        );
    }
    let head_only = request.method == "HEAD";
    let Some(path) = token_from_target(&request.target).and_then(|token| server.resolve(token))
    else {
        return write_headers(
            stream,
            "404 Not Found",
            &[("Content-Length", "0".to_string())],
        );
    };
    let mut file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(_) => {
            return write_headers(
                stream,
                "404 Not Found",
                &[("Content-Length", "0".to_string())],
            )
        }
    };
    let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let kind = content_type(&path);

    match request
        .range
        .as_deref()
        .and_then(|value| parse_range(value, len))
    {
        Some(Err(())) => write_headers(
            stream,
            "416 Range Not Satisfiable",
            &[
                ("Content-Range", format!("bytes */{len}")),
                ("Content-Length", "0".to_string()),
            ],
        ),
        Some(Ok((start, end))) => {
            let count = end - start + 1;
            write_headers(
                stream,
                "206 Partial Content",
                &[
                    ("Content-Type", kind.to_string()),
                    ("Content-Length", count.to_string()),
                    ("Content-Range", format!("bytes {start}-{end}/{len}")),
                    ("Accept-Ranges", "bytes".to_string()),
                    ("Cache-Control", "no-store".to_string()),
                ],
            )?;
            if head_only {
                return Ok(());
            }
            copy_range(stream, &mut file, start, count)
        }
        None => {
            write_headers(
                stream,
                "200 OK",
                &[
                    ("Content-Type", kind.to_string()),
                    ("Content-Length", len.to_string()),
                    ("Accept-Ranges", "bytes".to_string()),
                    ("Cache-Control", "no-store".to_string()),
                ],
            )?;
            if head_only {
                return Ok(());
            }
            copy_range(stream, &mut file, 0, len)
        }
    }
}

fn write_headers(
    stream: &mut TcpStream,
    status: &str,
    headers: &[(&str, String)],
) -> std::io::Result<()> {
    let mut out = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
    for (name, value) in headers {
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    stream.write_all(out.as_bytes())?;
    stream.flush()
}

fn copy_range(
    stream: &mut TcpStream,
    file: &mut std::fs::File,
    start: u64,
    count: u64,
) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(start))?;
    let mut remaining = count;
    let mut buffer = vec![0u8; CHUNK];
    while remaining > 0 {
        let want = remaining.min(buffer.len() as u64) as usize;
        let read = file.read(&mut buffer[..want])?;
        if read == 0 {
            break;
        }
        stream.write_all(&buffer[..read])?;
        remaining -= read as u64;
    }
    stream.flush()
}

/// Parse one `Range` header for a file of `len` bytes.
///
/// `None` means "no usable range, send the whole file" (a missing or malformed
/// header); `Some(Err(()))` means the requested range cannot be satisfied and
/// the answer is a 416. Ranges are inclusive, per RFC 7233.
fn parse_range(value: &str, len: u64) -> Option<Result<(u64, u64), ()>> {
    let trimmed = value.trim();
    match trimmed.get(..6) {
        Some(prefix) if prefix.eq_ignore_ascii_case("bytes=") => {}
        _ => return None,
    }
    let spec = trimmed.get(6..).unwrap_or_default();
    let spec = spec.split(',').next().unwrap_or_default().trim();
    if len == 0 {
        return Some(Err(()));
    }
    let (start_text, end_text) = spec.split_once('-')?;
    let start_text = start_text.trim();
    let end_text = end_text.trim();
    if start_text.is_empty() {
        let suffix: u64 = end_text.parse().ok()?;
        if suffix == 0 {
            return Some(Err(()));
        }
        return Some(Ok((len.saturating_sub(suffix), len - 1)));
    }
    let start: u64 = start_text.parse().ok()?;
    if start >= len {
        return Some(Err(()));
    }
    let end = if end_text.is_empty() {
        len - 1
    } else {
        let end: u64 = end_text.parse().ok()?;
        if end < start {
            return Some(Err(()));
        }
        end.min(len - 1)
    };
    Some(Ok((start, end)))
}

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .as_deref()
    {
        Some("mp4") | Some("m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("mov") => "video/quicktime",
        Some("gif") => "image/gif",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Shutdown;

    const CLIP: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCD"; // 40 bytes

    fn clip_on_disk() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("clip.mp4");
        std::fs::write(&path, CLIP).expect("write clip");
        (dir, path)
    }

    fn running_server() -> (tempfile::TempDir, Arc<Server>, String) {
        let (dir, path) = clip_on_disk();
        let server = Server::start().expect("server starts on loopback");
        let token = server.register(path.canonicalize().expect("canonical"));
        (dir, server, token)
    }

    /// Send a raw request and split the response into head and body.
    fn call(port: u16, raw: &str) -> (String, Vec<u8>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream.write_all(raw.as_bytes()).expect("send request");
        stream.shutdown(Shutdown::Write).ok();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("response has a head");
        (
            String::from_utf8_lossy(&response[..split]).into_owned(),
            response[split + 4..].to_vec(),
        )
    }

    #[test]
    fn serves_the_whole_file_with_media_headers() {
        let (_dir, server, token) = running_server();
        let (head, body) = call(
            server.port,
            &format!("GET /m/{token} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        );
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert!(head.contains("Content-Type: video/mp4"), "{head}");
        assert!(
            head.contains(&format!("Content-Length: {}", CLIP.len())),
            "{head}"
        );
        assert!(head.contains("Accept-Ranges: bytes"), "{head}");
        assert_eq!(body, CLIP);
    }

    #[test]
    fn honours_a_probe_range() {
        let (_dir, server, token) = running_server();
        let (head, body) = call(
            server.port,
            &format!("GET /m/{token} HTTP/1.1\r\nRange: bytes=0-1\r\n\r\n"),
        );
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert!(
            head.contains(&format!("Content-Range: bytes 0-1/{}", CLIP.len())),
            "{head}"
        );
        assert_eq!(body, b"01");
    }

    #[test]
    fn honours_middle_open_and_suffix_ranges() {
        let (_dir, server, token) = running_server();
        let case = |range: &str| {
            let (head, body) = call(
                server.port,
                &format!("GET /m/{token} HTTP/1.1\r\nRange: {range}\r\n\r\n"),
            );
            assert!(head.starts_with("HTTP/1.1 206"), "{range}: {head}");
            body
        };
        assert_eq!(case("bytes=10-13"), b"abcd");
        assert_eq!(case("bytes=38-"), b"CD");
        assert_eq!(case("bytes=-2"), b"CD");
        // An end past EOF is clamped, not rejected.
        assert_eq!(case("bytes=38-999"), b"CD");
    }

    #[test]
    fn rejects_an_unsatisfiable_range() {
        let (_dir, server, token) = running_server();
        let (head, body) = call(
            server.port,
            &format!("GET /m/{token} HTTP/1.1\r\nRange: bytes=100-200\r\n\r\n"),
        );
        assert!(head.starts_with("HTTP/1.1 416"), "{head}");
        assert!(
            head.contains(&format!("Content-Range: bytes */{}", CLIP.len())),
            "{head}"
        );
        assert!(body.is_empty());
    }

    #[test]
    fn head_answers_without_a_body() {
        let (_dir, server, token) = running_server();
        let (head, body) = call(server.port, &format!("HEAD /m/{token} HTTP/1.1\r\n\r\n"));
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(
            head.contains(&format!("Content-Length: {}", CLIP.len())),
            "{head}"
        );
        assert!(body.is_empty());
    }

    #[test]
    fn unknown_tokens_and_paths_are_not_served() {
        let (_dir, server, token) = running_server();
        for target in [
            "/m/00000000000000000000000000000000".to_string(),
            "/m/../../etc/passwd".to_string(),
            "/etc/passwd".to_string(),
            format!("/m/{token}extra"),
        ] {
            let (head, body) = call(server.port, &format!("GET {target} HTTP/1.1\r\n\r\n"));
            assert!(head.starts_with("HTTP/1.1 404"), "{target}: {head}");
            assert!(body.is_empty(), "{target}");
        }
    }

    #[test]
    fn refuses_methods_other_than_get_and_head() {
        let (_dir, server, token) = running_server();
        let (head, _) = call(
            server.port,
            &format!("POST /m/{token} HTTP/1.1\r\nContent-Length: 0\r\n\r\n"),
        );
        assert!(head.starts_with("HTTP/1.1 405"), "{head}");
    }

    #[test]
    fn the_same_file_keeps_one_token() {
        let (dir, path) = clip_on_disk();
        let server = Server::start().expect("server");
        let canonical = path.canonicalize().expect("canonical");
        let first = server.register(canonical.clone());
        let second = server.register(canonical);
        assert_eq!(first, second);
        assert_eq!(first.len(), 32);
        drop(dir);
    }

    #[test]
    fn only_recording_extensions_are_registered() {
        let (dir, path) = clip_on_disk();
        assert!(canonical_media_file(path.to_str().expect("utf-8")).is_ok());
        let text = dir.path().join("notes.txt");
        std::fs::write(&text, b"hi").expect("write");
        assert!(canonical_media_file(text.to_str().expect("utf-8")).is_err());
        assert!(canonical_media_file("/no/such/clip.mp4").is_err());
        assert!(canonical_media_file("   ").is_err());
    }

    #[test]
    fn range_parser_covers_the_edge_cases() {
        assert_eq!(parse_range("bytes=0-1", 40), Some(Ok((0, 1))));
        assert_eq!(parse_range("Bytes=5-", 40), Some(Ok((5, 39))));
        assert_eq!(parse_range("bytes=-0", 40), Some(Err(())));
        assert_eq!(parse_range("bytes=40-", 40), Some(Err(())));
        assert_eq!(parse_range("bytes=9-4", 40), Some(Err(())));
        assert_eq!(parse_range("items=0-1", 40), None);
        assert_eq!(parse_range("bytes=0-1", 0), Some(Err(())));
    }

    #[test]
    fn tokens_are_unguessable_hex() {
        let first = random_token();
        let second = random_token();
        assert_eq!(first.len(), 32);
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(first, second);
        assert_eq!(
            token_from_target(&format!("/m/{first}")),
            Some(first.as_str())
        );
        assert_eq!(token_from_target("/m/short"), None);
    }
}
