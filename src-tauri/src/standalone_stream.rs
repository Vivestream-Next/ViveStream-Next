use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::State;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct StreamServerInner {
    port: u16,
    token: String,
    files: Arc<Mutex<HashMap<String, PathBuf>>>,
    counter: u64,
}

#[derive(Default)]
pub struct StandaloneStreamState {
    inner: tokio::sync::Mutex<Option<StreamServerInner>>,
}

fn generate_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id() as u128;
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(nanos.to_le_bytes());
    hasher.update(pid.to_le_bytes());
    let digest = hasher.finalize();
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

pub fn mime_type_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "ogv" => "video/ogg",
        "ts" | "m2ts" => "video/mp2t",
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "flac" => "audio/flac",
        "opus" | "ogg" | "oga" => "audio/ogg",
        "wav" => "audio/wav",
        "wma" => "audio/x-ms-wma",
        "m3u" | "m3u8" => "application/vnd.apple.mpegurl",
        "vtt" => "text/vtt; charset=utf-8",
        "srt" | "ass" | "ssa" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Parse a single HTTP `Range: bytes=start-end` header against `file_len`.
/// Returns `Ok(Some((start, end_inclusive)))`, `Ok(None)` if no Range header, or `Err(())` if unsatisfiable.
pub fn parse_byte_range(range_header: Option<&str>, file_len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(raw) = range_header else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let Some(spec) = trimmed.strip_prefix("bytes=") else {
        return Ok(None);
    };
    let first = spec.split(',').next().unwrap_or("").trim();
    let Some((start_str, end_str)) = first.split_once('-') else {
        return Err(());
    };
    if file_len == 0 {
        return Err(());
    }

    if start_str.is_empty() {
        // Suffix range: bytes=-N
        let suffix: u64 = end_str.trim().parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let start = file_len.saturating_sub(suffix);
        Ok(Some((start, file_len - 1)))
    } else {
        let start: u64 = start_str.trim().parse().map_err(|_| ())?;
        if start >= file_len {
            return Err(());
        }
        let end = if end_str.trim().is_empty() {
            file_len - 1
        } else {
            let parsed: u64 = end_str.trim().parse().map_err(|_| ())?;
            parsed.min(file_len - 1)
        };
        if end < start {
            return Err(());
        }
        Ok(Some((start, end)))
    }
}

async fn handle_client(
    mut stream: TcpStream,
    token: String,
    files: Arc<Mutex<HashMap<String, PathBuf>>>,
) {
    let mut buf = vec![0u8; 8192];
    let n = match stream.read(&mut buf).await {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let mut lines = req.lines();
    let Some(request_line) = lines.next() else {
        return;
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("");
    let path_only = raw_target.split('?').next().unwrap_or("");

    if method == "OPTIONS" {
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, HEAD, OPTIONS\r\nAccess-Control-Allow-Headers: Range, Content-Type\r\nAccess-Control-Expose-Headers: Content-Range, Accept-Ranges, Content-Length\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(resp.as_bytes()).await;
        return;
    }

    if method != "GET" && method != "HEAD" {
        let _ = stream
            .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\n\r\n")
            .await;
        return;
    }

    let mut range_header: Option<String> = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("range") {
                range_header = Some(v.trim().to_string());
            }
        }
    }

    // Expected route: /stream/<token>/<id>
    let segs: Vec<&str> = path_only.trim_start_matches('/').split('/').collect();
    if segs.len() != 3 || segs[0] != "stream" || segs[1] != token {
        let _ = stream
            .write_all(b"HTTP/1.1 403 Forbidden\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n")
            .await;
        return;
    }
    let file_id = segs[2];
    let target_path = match files.lock().ok().and_then(|map| map.get(file_id).cloned()) {
        Some(p) => p,
        None => {
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n")
                .await;
            return;
        }
    };

    let mut file = match tokio::fs::File::open(&target_path).await {
        Ok(f) => f,
        Err(_) => {
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n")
                .await;
            return;
        }
    };
    let file_len = match file.metadata().await {
        Ok(m) => m.len(),
        Err(_) => return,
    };
    let mime = mime_type_for_path(&target_path);

    match parse_byte_range(range_header.as_deref(), file_len) {
        Err(()) => {
            let resp = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{file_len}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        }
        Ok(Some((start, end))) => {
            let content_len = end - start + 1;
            let header = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Type: {mime}\r\nContent-Length: {content_len}\r\nContent-Range: bytes {start}-{end}/{file_len}\r\nAccept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Expose-Headers: Content-Range, Accept-Ranges, Content-Length\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n"
            );
            if stream.write_all(header.as_bytes()).await.is_err() || method == "HEAD" {
                return;
            }
            if file
                .seek(std::io::SeekFrom::Start(start))
                .await
                .is_err()
            {
                return;
            }
            let mut remaining = content_len;
            let mut chunk = vec![0u8; 64 * 1024];
            while remaining > 0 {
                let to_read = (chunk.len() as u64).min(remaining) as usize;
                match file.read(&mut chunk[..to_read]).await {
                    Ok(0) => break,
                    Ok(read) => {
                        if stream.write_all(&chunk[..read]).await.is_err() {
                            break;
                        }
                        remaining -= read as u64;
                    }
                    Err(_) => break,
                }
            }
        }
        Ok(None) => {
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {file_len}\r\nAccept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Expose-Headers: Content-Range, Accept-Ranges, Content-Length\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n"
            );
            if stream.write_all(header.as_bytes()).await.is_err() || method == "HEAD" {
                return;
            }
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                match file.read(&mut chunk).await {
                    Ok(0) => break,
                    Ok(read) => {
                        if stream.write_all(&chunk[..read]).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }
}

/// Start (once) the ephemeral loopback HTTP byte-range server for Standalone Player HTML5 fallback
/// and return a token-gated URL for the requested local file path.
#[tauri::command]
pub async fn register_standalone_media_url(
    state: State<'_, StandaloneStreamState>,
    path: String,
) -> Result<String, String> {
    let cleaned = path
        .trim()
        .trim_matches('"')
        .strip_prefix("file:///")
        .map(|s| s.to_string())
        .unwrap_or_else(|| path.trim().trim_matches('"').to_string());
    let file_path = PathBuf::from(&cleaned);
    if !file_path.is_file() {
        return Err(format!("Media file not found: {}", file_path.display()));
    }

    let mut guard = state.inner.lock().await;
    if guard.is_none() {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| format!("Failed to bind standalone stream server: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .port();
        let token = generate_token();
        let files: Arc<Mutex<HashMap<String, PathBuf>>> = Arc::new(Mutex::new(HashMap::new()));

        let accept_token = token.clone();
        let accept_files = files.clone();
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((socket, _)) => {
                        let t = accept_token.clone();
                        let f = accept_files.clone();
                        tokio::spawn(async move {
                            handle_client(socket, t, f).await;
                        });
                    }
                    Err(_) => break,
                }
            }
        });

        *guard = Some(StreamServerInner {
            port,
            token,
            files,
            counter: 0,
        });
    }

    let inner = guard.as_mut().unwrap();
    inner.counter += 1;
    let id = inner.counter.to_string();
    {
        let mut map = inner.files.lock().map_err(|_| "Stream files mutex poisoned")?;
        // Keep only the latest few opened files in memory
        if map.len() > 8 {
            map.clear();
        }
        map.insert(id.clone(), file_path);
    }

    Ok(format!("http://127.0.0.1:{}/stream/{}/{id}", inner.port, inner.token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_byte_range() {
        assert_eq!(parse_byte_range(None, 1000), Ok(None));
        assert_eq!(parse_byte_range(Some("bytes=0-99"), 1000), Ok(Some((0, 99))));
        assert_eq!(parse_byte_range(Some("bytes=500-"), 1000), Ok(Some((500, 999))));
        assert_eq!(parse_byte_range(Some("bytes=500-5000"), 1000), Ok(Some((500, 999))));
        assert_eq!(parse_byte_range(Some("bytes=-100"), 1000), Ok(Some((900, 999))));
        assert_eq!(parse_byte_range(Some("bytes=1000-"), 1000), Err(()));
        assert_eq!(parse_byte_range(Some("bytes=200-100"), 1000), Err(()));
    }

    #[test]
    fn test_mime_type_for_path() {
        assert_eq!(mime_type_for_path(Path::new("a.mp4")), "video/mp4");
        assert_eq!(mime_type_for_path(Path::new("a.MKV")), "video/x-matroska");
        assert_eq!(mime_type_for_path(Path::new("a.flac")), "audio/flac");
        assert_eq!(mime_type_for_path(Path::new("a.webm")), "video/webm");
    }

    #[test]
    fn test_stream_server_serves_200_206_and_403() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
        let tmp = std::env::temp_dir().join(format!("vs_stream_test_{}.mp4", std::process::id()));
        let payload = b"0123456789abcdefghijklmnopqrstuvwxyz";
        std::fs::write(&tmp, payload).unwrap();

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let token = "secret123".to_string();
        let files = Arc::new(Mutex::new(HashMap::from([("1".to_string(), tmp.clone())])));

        let srv_token = token.clone();
        let srv_files = files.clone();
        let server_task = tokio::spawn(async move {
            for _ in 0..3 {
                let (sock, _) = listener.accept().await.unwrap();
                handle_client(sock, srv_token.clone(), srv_files.clone()).await;
            }
        });

        // 1. Wrong token -> 403
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(b"GET /stream/wrong/1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 403"));

        // 2. Full 200 OK
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(b"GET /stream/secret123/1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 200 OK"));
        assert!(out.contains("Content-Type: video/mp4"));
        assert!(out.ends_with("0123456789abcdefghijklmnopqrstuvwxyz"));

        // 3. Partial 206 Range
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(b"GET /stream/secret123/1 HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes=10-15\r\n\r\n").await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 206 Partial Content"));
        assert!(out.contains("Content-Range: bytes 10-15/36"));
        assert!(out.ends_with("abcdef"));

        server_task.await.unwrap();
        let _ = std::fs::remove_file(&tmp);
        });
    }
}
