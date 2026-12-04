//! Test helpers: a tiny VirusTotal mock server and the EICAR test file.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Key the mock accepts (64 hex characters like a real one).
pub const KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
pub const CLEAN_SHA: &str = "1111111111111111111111111111111111111111111111111111111111111111";
pub const BAD_SHA: &str = "2222222222222222222222222222222222222222222222222222222222222222";
pub const BUSY_SHA: &str = "3333333333333333333333333333333333333333333333333333333333333333";

/// The EICAR antivirus test string, built at runtime. Source and binaries
/// only hold it reversed and split, so no file on disk contains it.
pub fn eicar() -> Vec<u8> {
    let parts = ["*H+H$!ELIF-TSET-SURIVITNA-", "DRADNATS-RACIE$}7)CC7)^P(45XZP", "\\4[PA@%P!O5X"];
    parts.concat().chars().rev().collect::<String>().into_bytes()
}

pub fn sha256_hex(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    data_encoding::HEXLOWER.encode(&Sha256::digest(b))
}

#[derive(Default)]
pub struct Seen {
    /// "METHOD path" per request, in order.
    pub requests: Mutex<Vec<String>>,
    pub uploads: AtomicUsize,
    /// Bytes of the last upload body.
    pub upload_bytes: AtomicUsize,
    analysis_polls: AtomicUsize,
}

impl Seen {
    pub fn count(&self, prefix: &str) -> usize {
        self.requests.lock().unwrap().iter().filter(|r| r.starts_with(prefix)).count()
    }
}

pub struct Mock {
    pub base: String,
    pub seen: Arc<Seen>,
    /// Extra hash -> answer ("clean", "bad", "busy").
    pub extra: Arc<Mutex<HashMap<String, &'static str>>>,
}

fn clean_json() -> String {
    r#"{"data":{"attributes":{"last_analysis_stats":{"malicious":0,"suspicious":0,"undetected":60,"harmless":11,"type-unsupported":4},"first_submission_date":1735689600}}}"#.into()
}

fn bad_json() -> String {
    r#"{"data":{"attributes":{"last_analysis_stats":{"malicious":34,"suspicious":0,"undetected":37,"harmless":0},"popular_threat_classification":{"suggested_threat_label":"trojan.wacatac/test"},"last_analysis_results":{"Microsoft":{"category":"malicious","result":"Trojan:Win32/Wacatac.B!ml"}}}}}"#.into()
}

async fn handle(mut sock: tokio::net::TcpStream, seen: Arc<Seen>, extra: Arc<Mutex<HashMap<String, &'static str>>>, base: String) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 64 * 1024];
    // headers
    let head_end = loop {
        let n = match sock.read(&mut tmp).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        buf.extend_from_slice(&tmp[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.lines();
    let first = lines.next().unwrap_or_default().to_string();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    // body
    let mut body = buf[head_end..].to_vec();
    if let Some(len) = headers.get("content-length").and_then(|v| v.parse::<usize>().ok()) {
        while body.len() < len {
            match sock.read(&mut tmp).await {
                Ok(0) | Err(_) => break,
                Ok(n) => body.extend_from_slice(&tmp[..n]),
            }
        }
    } else if headers.get("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
        while !body.ends_with(b"0\r\n\r\n") {
            match sock.read(&mut tmp).await {
                Ok(0) | Err(_) => break,
                Ok(n) => body.extend_from_slice(&tmp[..n]),
            }
        }
    }
    seen.requests.lock().unwrap().push(format!("{method} {path}"));

    let key_ok = headers.get("x-apikey").map(String::as_str) == Some(KEY);
    let (code, json): (u16, String) = if !key_ok && !path.starts_with("/upload-big") {
        (401, r#"{"error":{"code":"WrongCredentialsError","message":"Wrong API key"}}"#.into())
    } else if method == "GET" && path.starts_with("/api/v3/files/upload_url") {
        (200, format!(r#"{{"data":"{base_host}/upload-big"}}"#, base_host = base.trim_end_matches("/api/v3")))
    } else if method == "GET" && path.starts_with("/api/v3/files/") {
        let sha = path.trim_start_matches("/api/v3/files/").to_lowercase();
        let kind = extra.lock().unwrap().get(&sha).copied().unwrap_or(match sha.as_str() {
            CLEAN_SHA => "clean",
            BAD_SHA => "bad",
            BUSY_SHA => "busy",
            _ if sha == huck::scan::vt::KNOWN_SHA => "clean",
            _ => "unknown",
        });
        match kind {
            "clean" => (200, clean_json()),
            "bad" => (200, bad_json()),
            "busy" => (429, r#"{"error":{"code":"QuotaExceededError"}}"#.into()),
            _ => (404, r#"{"error":{"code":"NotFoundError"}}"#.into()),
        }
    } else if method == "POST" && (path == "/api/v3/files" || path.starts_with("/upload-big")) {
        seen.uploads.fetch_add(1, Ordering::SeqCst);
        seen.upload_bytes.store(body.len(), Ordering::SeqCst);
        (200, r#"{"data":{"type":"analysis","id":"an-1"}}"#.into())
    } else if method == "GET" && path.starts_with("/api/v3/analyses/") {
        // first poll: still queued, then done
        let n = seen.analysis_polls.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            (200, r#"{"data":{"attributes":{"status":"queued"}}}"#.into())
        } else {
            (200, r#"{"data":{"attributes":{"status":"completed","stats":{"malicious":0,"suspicious":0,"undetected":68,"harmless":0}}}}"#.into())
        }
    } else {
        (404, "{}".into())
    };
    let reason = match code {
        200 => "OK",
        401 => "Unauthorized",
        404 => "Not Found",
        429 => "Too Many Requests",
        _ => "X",
    };
    let resp = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
        json.len()
    );
    let _ = sock.write_all(resp.as_bytes()).await;
    let _ = sock.shutdown().await;
}

/// Start the mock on 127.0.0.1 (random port) in the current runtime.
pub async fn start() -> Mock {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v3", l.local_addr().unwrap());
    let seen = Arc::new(Seen::default());
    let extra: Arc<Mutex<HashMap<String, &'static str>>> = Arc::default();
    let (s2, e2, b2) = (seen.clone(), extra.clone(), base.clone());
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = l.accept().await else { break };
            tokio::spawn(handle(sock, s2.clone(), e2.clone(), b2.clone()));
        }
    });
    Mock { base, seen, extra }
}
