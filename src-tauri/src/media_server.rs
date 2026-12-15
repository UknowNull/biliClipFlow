//! 本机视频服务：只监听 127.0.0.1，给软件内的播放器按 Range 分段读取本地视频文件。
//! 软件自带的 asset 协议每次最多返回约 1MB，大文件（几 GB、索引几十 MB）在系统播放器里加载不稳定，
//! 这里用标准 HTTP Range 响应，系统播放器支持最好。只能访问通过 `url_for` 登记过的文件，URL 带随机令牌。

use std::collections::HashMap;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct Server {
    port: u16,
    token: String,
    files: Mutex<HashMap<String, PathBuf>>,
}

static SERVER: OnceLock<Result<Server, String>> = OnceLock::new();

fn server() -> Result<&'static Server, String> {
    SERVER
        .get_or_init(|| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| format!("启动本机视频服务失败: {}", e))?;
            listener.set_nonblocking(true).map_err(|e| format!("启动本机视频服务失败: {}", e))?;
            let port = listener.local_addr().map_err(|e| format!("启动本机视频服务失败: {}", e))?.port();
            tauri::async_runtime::spawn(async move {
                let listener = match TcpListener::from_std(listener) {
                    Ok(l) => l,
                    Err(_) => return,
                };
                // accept 偶发失败（如文件句柄暂时耗尽）时稍等重试，不让服务就此停掉
                loop {
                    match listener.accept().await {
                        Ok((stream, _)) => {
                            tauri::async_runtime::spawn(async move {
                                let _ = handle(stream).await;
                            });
                        }
                        Err(_) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
                    }
                }
            });
            Ok(Server { port, token: uuid::Uuid::new_v4().simple().to_string(), files: Mutex::new(HashMap::new()) })
        })
        .as_ref()
        .map_err(|e| e.clone())
}

/// 登记一个本地文件，返回播放器可用的 URL
pub fn url_for(path: &Path) -> Result<String, String> {
    let s = server()?;
    let key = format!("{:x}", md5::compute(path.to_string_lossy().as_bytes()));
    s.files.lock().map_err(|_| "本机视频服务状态异常".to_string())?.insert(key.clone(), path.to_path_buf());
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    Ok(format!("http://127.0.0.1:{}/{}/{}.{}", s.port, s.token, key, ext))
}

async fn respond(stream: &mut TcpStream, status: &str) -> std::io::Result<()> {
    stream
        .write_all(format!("HTTP/1.1 {}\r\nContent-Length: 0\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n", status).as_bytes())
        .await
}

async fn handle(mut stream: TcpStream) -> std::io::Result<()> {
    // 读请求头（最多 16KB）
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        // 请求头 10 秒内没读完就断开，避免慢连接一直占着
        let n = match tokio::time::timeout(std::time::Duration::from_secs(10), stream.read(&mut chunk)).await {
            Ok(r) => r?,
            Err(_) => return Ok(()),
        };
        if n == 0 || buf.len() > 16 * 1024 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("").to_string();
    let target = first.next().unwrap_or("").to_string();
    if method == "OPTIONS" {
        return stream
            .write_all(b"HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Range\r\nConnection: close\r\n\r\n")
            .await;
    }
    if method != "GET" && method != "HEAD" {
        return respond(&mut stream, "405 Method Not Allowed").await;
    }
    let range = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("range"))
        .map(|(_, v)| v.trim().to_string());

    // /<token>/<key>.<ext>
    let mut parts = target.trim_start_matches('/').split('/');
    let (token, file) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let Ok(s) = server() else { return respond(&mut stream, "500 Internal Server Error").await };
    if token != s.token {
        return respond(&mut stream, "403 Forbidden").await;
    }
    let key = file.split('.').next().unwrap_or("");
    let path = match s.files.lock().ok().and_then(|m| m.get(key).cloned()) {
        Some(p) => p,
        None => return respond(&mut stream, "404 Not Found").await,
    };
    let mut f = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(_) => return respond(&mut stream, "404 Not Found").await,
    };
    let len = f.metadata().await?.len();
    let mime = match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("mov") => "video/quicktime",
        _ => "video/mp4",
    };

    // 只支持单段 Range：bytes=a-b / bytes=a- / bytes=-n
    let parsed = range.as_deref().and_then(|r| r.strip_prefix("bytes=")).and_then(|r| {
        let (a, b) = r.split(',').next()?.trim().split_once('-')?;
        match (a.trim().parse::<u64>().ok(), b.trim().parse::<u64>().ok()) {
            (Some(a), Some(b)) => Some((a, b.min(len.saturating_sub(1)))),
            (Some(a), None) => Some((a, len.saturating_sub(1))),
            (None, Some(n)) => Some((len.saturating_sub(n), len.saturating_sub(1))),
            _ => None,
        }
    });
    let (start, end, status) = match parsed {
        Some((a, b)) if a <= b && a < len => (a, b, "206 Partial Content"),
        Some(_) => {
            return stream
                .write_all(format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{}\r\nContent-Length: 0\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n", len).as_bytes())
                .await
        }
        None => (0, len.saturating_sub(1), "200 OK"),
    };
    let body_len = if len == 0 { 0 } else { end - start + 1 };
    let mut header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nConnection: close\r\n",
        status, mime, body_len
    );
    if status.starts_with("206") {
        header.push_str(&format!("Content-Range: bytes {}-{}/{}\r\n", start, end, len));
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes()).await?;
    if method == "HEAD" || body_len == 0 {
        return Ok(());
    }
    f.seek(SeekFrom::Start(start)).await?;
    // 播放器拖动时会直接断开连接，这里的写错误属于正常情况
    let _ = tokio::io::copy(&mut f.take(body_len), &mut stream).await;
    let _ = stream.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    fn get(url: &str, range: &str) -> String {
        let rest = url.trim_start_matches("http://");
        let (host, path) = rest.split_once('/').unwrap();
        let mut s = std::net::TcpStream::connect(host).unwrap();
        write!(s, "GET /{} HTTP/1.1\r\nHost: {}\r\nRange: {}\r\n\r\n", path, host, range).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        String::from_utf8_lossy(&out).to_string()
    }

    #[test]
    fn serves_byte_ranges_of_registered_file() {
        let dir = std::env::temp_dir().join(format!("media_server_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("录播 测试！.mp4");
        std::fs::write(&file, b"0123456789").unwrap();
        let url = super::url_for(&file).unwrap();
        let resp = get(&url, "bytes=2-5");
        assert!(resp.starts_with("HTTP/1.1 206"), "{}", resp);
        assert!(resp.contains("Content-Range: bytes 2-5/10"));
        assert!(resp.ends_with("\r\n\r\n2345"));
        // 令牌不对时拒绝
        let bad = url.replacen(&url.split('/').nth(3).unwrap().to_string(), "x", 1);
        assert!(get(&bad, "bytes=0-1").starts_with("HTTP/1.1 403"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
