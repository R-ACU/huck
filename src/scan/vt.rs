//! VirusTotal API v3: hash lookup before accepting, optional upload of unknown
//! programs after the download, key check. Free keys allow 4 requests per
//! minute and 500 per day: every request goes through one FIFO [`Limiter`].
//!
//! The base URL is configurable so tests can point it at a local mock server.

use super::VtVerdict;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

pub const DEFAULT_BASE: &str = "https://www.virustotal.com/api/v3";
/// Page where a signed-in user finds their own key.
pub const KEY_PAGE: &str = "https://www.virustotal.com/gui/my-apikey";
pub const PER_MINUTE: usize = 4;
pub const PER_DAY: u32 = 500;
/// Direct upload limit; bigger files need an upload URL first.
pub const DIRECT_UPLOAD_MAX: u64 = 32 * 1024 * 1024;
/// VirusTotal does not take files above 650 MB.
pub const UPLOAD_MAX: u64 = 650 * 1024 * 1024;
/// Detections needed to call a file a threat.
pub const THREAT_MIN: u32 = 1;
/// SHA-256 of the EICAR test file: VirusTotal always knows it, so it checks a key.
pub const KNOWN_SHA: &str = "275a021bbfb6489e54d471899f7db9d1663fc695ec2fe2a2c4538aabf651fd0f";
/// How long a lookup result is reused for the same hash.
const CACHE_FOR: Duration = Duration::from_secs(30 * 60);
/// Waits between analysis polls after an upload (sum about 2 minutes).
const POLL_WAITS: [u64; 5] = [15, 20, 25, 30, 30];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VtErr {
    NoKey,
    BadKey,
    /// HTTP 429 (quota).
    Busy,
    /// Our own daily budget is used up.
    DailyLimit,
    TooBig,
    Canceled,
    Net(String),
}

impl VtErr {
    pub fn verdict(&self) -> VtVerdict {
        match self {
            VtErr::NoKey => VtVerdict::NoKey,
            VtErr::BadKey => VtVerdict::BadKey,
            VtErr::Busy => VtVerdict::Busy,
            VtErr::DailyLimit => VtVerdict::DailyLimit,
            VtErr::TooBig | VtErr::Canceled => VtVerdict::NotChecked,
            VtErr::Net(_) => VtVerdict::Offline,
        }
    }
}

// ------------------------------------------------------------------ limiter

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Usage {
    day: String,
    count: u32,
}

struct LState {
    recent: VecDeque<Instant>,
    usage: Usage,
}

/// FIFO rate limiter: callers queue on an async mutex and leave it only when a
/// slot in the last minute is free. The daily count is persisted.
pub struct Limiter {
    state: tokio::sync::Mutex<LState>,
    per_min: usize,
    per_day: u32,
    file: Option<PathBuf>,
}

fn today() -> String {
    chrono::Local::now().date_naive().to_string()
}

impl Limiter {
    pub fn new(per_min: usize, per_day: u32, file: Option<PathBuf>) -> Self {
        let usage: Usage = file.as_deref().map(crate::store::load_json).unwrap_or_default();
        Self {
            state: tokio::sync::Mutex::new(LState {
                recent: VecDeque::new(),
                usage,
            }),
            per_min,
            per_day,
            file,
        }
    }

    pub async fn acquire(&self, cancel: &CancellationToken) -> Result<(), VtErr> {
        let mut g = tokio::select! {
            g = self.state.lock() => g,
            _ = cancel.cancelled() => return Err(VtErr::Canceled),
        };
        loop {
            let now = Instant::now();
            while g.recent.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60)) {
                g.recent.pop_front();
            }
            let day = today();
            if g.usage.day != day {
                g.usage = Usage { day, count: 0 };
            }
            if g.usage.count >= self.per_day {
                return Err(VtErr::DailyLimit);
            }
            if g.recent.len() < self.per_min {
                g.recent.push_back(now);
                g.usage.count += 1;
                if let Some(f) = &self.file {
                    let _ = crate::store::save_json(f, &g.usage);
                }
                return Ok(());
            }
            let until = g.recent[0] + Duration::from_secs(60);
            tokio::select! {
                _ = tokio::time::sleep_until(until) => {}
                _ = cancel.cancelled() => return Err(VtErr::Canceled),
            }
        }
    }

    /// After a 429: treat the current minute as used up.
    pub async fn saturate(&self) {
        let mut g = self.state.lock().await;
        let now = Instant::now();
        while g.recent.len() < self.per_min {
            g.recent.push_back(now);
        }
    }

    pub async fn used_today(&self) -> u32 {
        self.state.lock().await.usage.count
    }
}

// ------------------------------------------------------------------ client

pub struct Client {
    base: String,
    key: Mutex<Option<String>>,
    pub limiter: Limiter,
    cache: Mutex<HashMap<String, (Instant, VtVerdict)>>,
    poll_waits: Vec<Duration>,
}

fn http() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        // reqwest is built without its own crypto provider; use ring like iroh
        // does (deprecated only for lacking post-quantum key exchange; aws-lc
        // would need cmake and nasm to build on Windows)
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        reqwest::Client::builder()
            .user_agent(concat!("Huck/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default()
    })
}

/// Looks like a VirusTotal key (64 hex characters).
pub fn key_shape_ok(k: &str) -> bool {
    k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit())
}

fn net(e: reqwest::Error) -> VtErr {
    VtErr::Net(e.without_url().to_string())
}

fn status_err(code: u16) -> VtErr {
    match code {
        401 | 403 => VtErr::BadKey,
        429 => VtErr::Busy,
        c => VtErr::Net(format!("HTTP {c}")),
    }
}

impl Client {
    pub fn new(base: Option<String>, usage_file: Option<PathBuf>) -> Self {
        Self {
            base: base.unwrap_or_else(|| DEFAULT_BASE.to_string()).trim_end_matches('/').to_string(),
            key: Mutex::new(None),
            limiter: Limiter::new(PER_MINUTE, PER_DAY, usage_file),
            cache: Mutex::new(HashMap::new()),
            poll_waits: POLL_WAITS.iter().map(|s| Duration::from_secs(*s)).collect(),
        }
    }

    /// Requests per minute (premium keys allow more; tests use a high value).
    pub fn with_rate(mut self, per_minute: usize) -> Self {
        let file = self.limiter.file.clone();
        self.limiter = Limiter::new(per_minute.max(1), PER_DAY, file);
        self
    }

    /// Shorter waits between analysis polls (tests against a mock server).
    pub fn with_poll_waits(mut self, waits: Vec<Duration>) -> Self {
        self.poll_waits = waits;
        self
    }

    pub fn set_key(&self, k: Option<String>) {
        *self.key.lock() = k.filter(|s| !s.is_empty());
        self.cache.lock().clear();
    }

    pub fn key_text(&self) -> String {
        self.key.lock().clone().unwrap_or_default()
    }

    pub fn has_key(&self) -> bool {
        self.key.lock().is_some()
    }

    fn key(&self) -> Result<String, VtErr> {
        self.key.lock().clone().ok_or(VtErr::NoKey)
    }

    async fn get(&self, key: &str, url: &str, cancel: &CancellationToken) -> Result<(u16, Value), VtErr> {
        self.limiter.acquire(cancel).await?;
        let req = http().get(url).header("x-apikey", key).header("accept", "application/json").send();
        let resp = tokio::select! {
            r = req => r.map_err(net)?,
            _ = cancel.cancelled() => return Err(VtErr::Canceled),
        };
        let code = resp.status().as_u16();
        if code == 429 {
            self.limiter.saturate().await;
        }
        let v = resp.json::<Value>().await.unwrap_or(Value::Null);
        Ok((code, v))
    }

    /// Hash lookup. Never uploads anything.
    pub async fn lookup(&self, sha256: &str, cancel: &CancellationToken) -> VtVerdict {
        let sha = sha256.to_lowercase();
        if let Some((at, v)) = self.cache.lock().get(&sha).cloned() {
            if at.elapsed() < CACHE_FOR {
                return v;
            }
        }
        let key = match self.key() {
            Ok(k) => k,
            Err(e) => return e.verdict(),
        };
        let url = format!("{}/files/{sha}", self.base);
        let v = match self.get(&key, &url, cancel).await {
            Ok((200, body)) => parse_file(&body),
            Ok((404, _)) => VtVerdict::Unknown,
            Ok((code, _)) => status_err(code).verdict(),
            Err(e) => e.verdict(),
        };
        if matches!(v, VtVerdict::Clean { .. } | VtVerdict::Threat { .. } | VtVerdict::Unknown) {
            self.cache.lock().insert(sha, (Instant::now(), v.clone()));
        }
        v
    }

    /// Check a key with one lookup of a hash VirusTotal surely knows.
    pub async fn check_key(&self, key: &str) -> Result<(), VtErr> {
        let url = format!("{}/files/{KNOWN_SHA}", self.base);
        match self.get(key, &url, &CancellationToken::new()).await? {
            (200, _) | (404, _) => Ok(()),
            (code, _) => Err(status_err(code)),
        }
    }

    /// Upload a file and return the analysis id.
    pub async fn upload(&self, path: &Path, name: &str, cancel: &CancellationToken) -> Result<String, VtErr> {
        let key = self.key()?;
        let size = tokio::fs::metadata(path).await.map_err(|e| VtErr::Net(e.to_string()))?.len();
        if size > UPLOAD_MAX {
            return Err(VtErr::TooBig);
        }
        let url = if size <= DIRECT_UPLOAD_MAX {
            format!("{}/files", self.base)
        } else {
            match self.get(&key, &format!("{}/files/upload_url", self.base), cancel).await? {
                (200, v) => v["data"].as_str().map(str::to_string).ok_or_else(|| VtErr::Net("no upload url".into()))?,
                (code, _) => return Err(status_err(code)),
            }
        };
        self.limiter.acquire(cancel).await?;
        let file = tokio::fs::File::open(path).await.map_err(|e| VtErr::Net(e.to_string()))?;
        let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::new(file));
        let part = reqwest::multipart::Part::stream_with_length(body, size).file_name(name.to_string());
        let form = reqwest::multipart::Form::new().part("file", part);
        let req = http()
            .post(&url)
            .header("x-apikey", &key)
            .multipart(form)
            .timeout(Duration::from_secs(30 * 60))
            .send();
        let resp = tokio::select! {
            r = req => r.map_err(net)?,
            _ = cancel.cancelled() => return Err(VtErr::Canceled),
        };
        let code = resp.status().as_u16();
        if code != 200 {
            if code == 429 {
                self.limiter.saturate().await;
            }
            return Err(status_err(code));
        }
        let v = resp.json::<Value>().await.map_err(net)?;
        v["data"]["id"].as_str().map(str::to_string).ok_or_else(|| VtErr::Net("no analysis id".into()))
    }

    /// Wait for an analysis (about 2 minutes at most). `NotChecked` on timeout.
    pub async fn analysis(&self, id: &str, cancel: &CancellationToken) -> VtVerdict {
        let key = match self.key() {
            Ok(k) => k,
            Err(e) => return e.verdict(),
        };
        let url = format!("{}/analyses/{id}", self.base);
        for wait in self.poll_waits.clone() {
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = cancel.cancelled() => return VtVerdict::NotChecked,
            }
            match self.get(&key, &url, cancel).await {
                Ok((200, body)) => {
                    if let Some(v) = parse_analysis(&body) {
                        return v;
                    }
                }
                Ok((code, _)) => return status_err(code).verdict(),
                Err(e) => return e.verdict(),
            }
        }
        VtVerdict::NotChecked
    }
}

// ------------------------------------------------------------------ parsing

fn n(v: &Value) -> u32 {
    v.as_u64().unwrap_or(0) as u32
}

/// malicious, total (engines that gave an answer)
fn stats(s: &Value) -> (u32, u32) {
    let mal = n(&s["malicious"]);
    let total = mal + n(&s["suspicious"]) + n(&s["undetected"]) + n(&s["harmless"]);
    (mal, total)
}

/// A readable threat name: VirusTotal's suggested label, else Microsoft's
/// result, else the first engine result that flagged the file.
fn threat_name(attrs: &Value, results: &Value) -> String {
    if let Some(s) = attrs["popular_threat_classification"]["suggested_threat_label"].as_str() {
        if !s.is_empty() {
            return s.to_string();
        }
    }
    if let Some(s) = results["Microsoft"]["result"].as_str() {
        if !s.is_empty() {
            return s.to_string();
        }
    }
    if let Some(map) = results.as_object() {
        let mut flagged: Vec<(&String, &Value)> = map
            .iter()
            .filter(|(_, r)| r["category"].as_str() == Some("malicious") && r["result"].is_string())
            .collect();
        flagged.sort_by(|a, b| a.0.cmp(b.0));
        if let Some((_, r)) = flagged.first() {
            return r["result"].as_str().unwrap_or_default().to_string();
        }
    }
    String::new()
}

/// `GET /files/{sha}` answer.
pub fn parse_file(v: &Value) -> VtVerdict {
    let a = &v["data"]["attributes"];
    let (mal, total) = stats(&a["last_analysis_stats"]);
    if mal >= THREAT_MIN {
        return VtVerdict::Threat {
            positives: mal,
            total,
            name: threat_name(a, &a["last_analysis_results"]),
        };
    }
    let since = a["first_submission_date"]
        .as_i64()
        .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
        .map(|d| chrono::Datelike::year(&d));
    VtVerdict::Clean { total, since, uploaded: false }
}

/// `GET /analyses/{id}` answer; `None` while queued or running.
pub fn parse_analysis(v: &Value) -> Option<VtVerdict> {
    let a = &v["data"]["attributes"];
    if a["status"].as_str() != Some("completed") {
        return None;
    }
    let (mal, total) = stats(&a["stats"]);
    Some(if mal >= THREAT_MIN {
        VtVerdict::Threat {
            positives: mal,
            total,
            name: threat_name(a, &a["results"]),
        }
    } else {
        VtVerdict::Clean { total, since: None, uploaded: true }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_clean_and_threat() {
        let clean = json!({"data":{"attributes":{
            "last_analysis_stats":{"malicious":0,"suspicious":0,"undetected":60,"harmless":11,"type-unsupported":5},
            "first_submission_date": 1735689600}}});
        assert_eq!(parse_file(&clean), VtVerdict::Clean { total: 71, since: Some(2025), uploaded: false });
        let bad = json!({"data":{"attributes":{
            "last_analysis_stats":{"malicious":34,"suspicious":2,"undetected":35,"harmless":0},
            "last_analysis_results":{"Zeta":{"category":"malicious","result":"Gen.Z"},"Microsoft":{"category":"malicious","result":"Trojan:Win32/Wacatac.B!ml"}}}}});
        assert_eq!(
            parse_file(&bad),
            VtVerdict::Threat { positives: 34, total: 71, name: "Trojan:Win32/Wacatac.B!ml".into() }
        );
        let labeled = json!({"data":{"attributes":{
            "last_analysis_stats":{"malicious":3,"undetected":10},
            "popular_threat_classification":{"suggested_threat_label":"trojan.wacatac/generic"}}}});
        assert!(matches!(parse_file(&labeled), VtVerdict::Threat { name, .. } if name == "trojan.wacatac/generic"));
    }

    #[test]
    fn parse_analysis_states() {
        assert_eq!(parse_analysis(&json!({"data":{"attributes":{"status":"queued"}}})), None);
        let done = json!({"data":{"attributes":{"status":"completed","stats":{"malicious":0,"undetected":70}}}});
        assert_eq!(parse_analysis(&done), Some(VtVerdict::Clean { total: 70, since: None, uploaded: true }));
    }

    #[tokio::test(start_paused = true)]
    async fn limiter_spaces_requests() {
        let l = Limiter::new(4, 500, None);
        let c = CancellationToken::new();
        let t0 = Instant::now();
        for _ in 0..4 {
            l.acquire(&c).await.unwrap();
        }
        assert!(t0.elapsed() < Duration::from_secs(1), "first four at once");
        l.acquire(&c).await.unwrap();
        assert!(t0.elapsed() >= Duration::from_secs(60), "fifth waits a minute");
        let l = Limiter::new(4, 2, None);
        l.acquire(&c).await.unwrap();
        l.acquire(&c).await.unwrap();
        assert_eq!(l.acquire(&c).await, Err(VtErr::DailyLimit));
    }
}
