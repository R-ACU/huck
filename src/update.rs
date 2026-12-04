//! Self-update from GitHub Releases.
//!
//! Flow: ask `GET <api>/repos/<owner>/<repo>/releases/latest` (at start, then
//! every 6 hours, no token), compare the tag with `CARGO_PKG_VERSION`, and
//! when the user clicks "Update now": download the exe and its `.sig`, check
//! the Ed25519 signature against the public key built into the app, swap the
//! files next to the running exe (`<exe>.old` stays until the next start) and
//! hand over to the new process. Unsigned or wrongly signed downloads are never
//! installed. Any failure leaves the old exe in place and working.
//!
//! The signed message is `SIG_CONTEXT \n version \n sha256(exe) \n`, so a
//! signature for one version cannot be replayed under another tag.

use crate::brand;
use chrono::{DateTime, Local};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AO};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::sync::Notify;

/// Never change: apps already out there sign-check against exactly this text.
pub const SIG_CONTEXT: &str = "toss-update-v1";
pub const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
pub const DEFAULT_API: &str = "https://api.github.com";

// ===================================================================== version

/// `MAJOR.MINOR.PATCH` with an optional pre-release suffix (lower than the release).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl Version {
    /// Parses `1.2.3`, `v1.2.3`, `1.2.3-beta.1`; build metadata (`+…`) is ignored.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
        let s = s.split('+').next()?;
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (s, None),
        };
        let mut it = core.split('.');
        let num = |p: Option<&str>| -> Option<u64> {
            let p = p?;
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse().ok()
        };
        let v = Version {
            major: num(it.next())?,
            minor: num(it.next())?,
            patch: num(it.next())?,
            pre,
        };
        if it.next().is_some() {
            return None;
        }
        Some(v)
    }

    /// The version of this build.
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version {
            major: 0,
            minor: 0,
            patch: 0,
            pre: None,
        })
    }
}

impl Ord for Version {
    fn cmp(&self, o: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(o.major, o.minor, o.patch))
            .then_with(|| match (&self.pre, &o.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => cmp_pre(a, b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

/// Semver pre-release order: dot parts, numbers below words, numbers numerically.
fn cmp_pre(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.split('.'), b.split('.'));
    loop {
        match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(p), Some(q)) => {
                let o = match (p.parse::<u64>(), q.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => p.cmp(q),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(p) = &self.pre {
            write!(f, "-{p}")?;
        }
        Ok(())
    }
}

// ===================================================================== signatures

pub fn sha256_hex(b: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(b))
}

/// The bytes that get signed for one release.
pub fn signed_message(version: &Version, exe: &[u8]) -> Vec<u8> {
    format!("{SIG_CONTEXT}\n{version}\n{}\n", sha256_hex(exe)).into_bytes()
}

/// Contents of a `.sig` file: a comment line plus the signature in hex.
pub fn sign(secret: &[u8; 32], version: &Version, exe: &[u8]) -> String {
    let key = SigningKey::from_bytes(secret);
    let sig = key.sign(&signed_message(version, exe));
    format!("# {SIG_CONTEXT} {version}\n{}\n", data_encoding::HEXLOWER.encode(&sig.to_bytes()))
}

/// Public key (hex) for a secret key.
pub fn public_hex(secret: &[u8; 32]) -> String {
    data_encoding::HEXLOWER.encode(SigningKey::from_bytes(secret).verifying_key().as_bytes())
}

pub fn parse_hex32(s: &str) -> Option<[u8; 32]> {
    let b = data_encoding::HEXLOWER_PERMISSIVE.decode(s.trim().as_bytes()).ok()?;
    b.try_into().ok()
}

/// The signature from a `.sig` file (lines starting with `#` are comments).
pub fn parse_sig(text: &str) -> Option<[u8; 64]> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'))?;
    let b = data_encoding::HEXLOWER_PERMISSIVE.decode(line.as_bytes()).ok()?;
    b.try_into().ok()
}

/// Checks `sig_text` for `exe` as release `version`. Strict Ed25519 (no malleable signatures).
pub fn verify(public: &[u8; 32], version: &Version, exe: &[u8], sig_text: &str) -> Result<(), Fail> {
    let sig = parse_sig(sig_text).ok_or(Fail::BadSignature)?;
    let key = VerifyingKey::from_bytes(public).map_err(|_| Fail::BadSignature)?;
    key.verify_strict(&signed_message(version, exe), &Signature::from_bytes(&sig))
        .map_err(|_| Fail::BadSignature)
}

// ===================================================================== GitHub

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Release {
    pub version: Version,
    pub tag: String,
    /// Release notes (Markdown as written on GitHub).
    pub notes: String,
    pub exe_url: Option<String>,
    pub sig_url: Option<String>,
    pub size: u64,
}

#[derive(Debug)]
pub enum CheckErr {
    /// No network, DNS, TLS, timeout.
    Net(String),
    /// 404 (no release yet, repo private or missing), rate limit, other status.
    Status(u16),
    /// Answer we do not understand (no tag, tag is not a version).
    Parse,
}

impl fmt::Display for CheckErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckErr::Net(e) => write!(f, "network: {e}"),
            CheckErr::Status(c) => write!(f, "HTTP {c}"),
            CheckErr::Parse => write!(f, "unexpected answer"),
        }
    }
}

/// API base: GitHub. Builds with the `testhooks` feature accept `HUCK_UPDATE_BASE`
/// (local mock server); release builds cannot be pointed anywhere else.
pub fn api_base() -> String {
    #[cfg(feature = "testhooks")]
    if let Some(b) = std::env::var("HUCK_UPDATE_BASE").ok().filter(|b| !b.trim().is_empty()) {
        return b.trim().trim_end_matches('/').to_string();
    }
    DEFAULT_API.to_string()
}

fn http() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        reqwest::Client::builder()
            .user_agent(concat!("Huck-Updater/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_default()
    })
}

#[derive(serde::Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(serde::Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// The latest published release of `owner/repo`.
pub async fn fetch_latest(base: &str, owner: &str, repo: &str) -> Result<Release, CheckErr> {
    let url = format!("{}/repos/{owner}/{repo}/releases/latest", base.trim_end_matches('/'));
    let r = http()
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| CheckErr::Net(e.without_url().to_string()))?;
    if !r.status().is_success() {
        return Err(CheckErr::Status(r.status().as_u16()));
    }
    let gh: GhRelease = r.json().await.map_err(|_| CheckErr::Parse)?;
    if gh.draft || gh.prerelease {
        return Err(CheckErr::Parse);
    }
    let version = Version::parse(&gh.tag_name).ok_or(CheckErr::Parse)?;
    let exe = gh.assets.iter().find(|a| a.name.eq_ignore_ascii_case(brand::UPDATE_ASSET));
    let sig_name = format!("{}.sig", brand::UPDATE_ASSET);
    let sig = gh.assets.iter().find(|a| a.name.eq_ignore_ascii_case(&sig_name));
    Ok(Release {
        version,
        tag: gh.tag_name.clone(),
        notes: gh.body.unwrap_or_default().trim().to_string(),
        exe_url: exe.map(|a| a.browser_download_url.clone()),
        sig_url: sig.map(|a| a.browser_download_url.clone()),
        size: exe.map(|a| a.size).unwrap_or(0),
    })
}

/// Download into memory, reporting `(done, total)`. Refuses more than 512 MB.
pub async fn download(url: &str, mut progress: impl FnMut(u64, u64)) -> Result<Vec<u8>, String> {
    const MAX: u64 = 512 * 1024 * 1024;
    let mut r = http()
        .get(url)
        .header("Accept", "application/octet-stream")
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status().as_u16()));
    }
    let total = r.content_length().unwrap_or(0);
    if total > MAX {
        return Err("too large".into());
    }
    let mut out = Vec::with_capacity(total as usize);
    while let Some(chunk) = r.chunk().await.map_err(|e| e.without_url().to_string())? {
        out.extend_from_slice(&chunk);
        if out.len() as u64 > MAX {
            return Err("too large".into());
        }
        progress(out.len() as u64, total.max(out.len() as u64));
    }
    Ok(out)
}

// ===================================================================== files

/// `<exe>.old`: the previous exe after a swap, deleted at the next start.
pub fn old_path(exe: &Path) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}

/// `<exe>.new`: the download before the swap.
pub fn new_path(exe: &Path) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(".new");
    PathBuf::from(s)
}

/// Put `bytes` in place of `exe`. The running exe is renamed to `<exe>.old`
/// (Windows allows renaming a running exe, not overwriting it). On any error
/// everything is put back and the old exe stays where it was.
pub fn swap(exe: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let new = new_path(exe);
    let old = old_path(exe);
    // leftovers of an earlier attempt
    let _ = std::fs::remove_file(&new);
    if old.exists() {
        std::fs::remove_file(&old)?;
    }
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&new)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    if let Err(e) = std::fs::rename(exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    Ok(())
}

/// Undo [`swap`] (the new exe could not be started).
pub fn rollback(exe: &Path) -> std::io::Result<()> {
    let old = old_path(exe);
    if !old.exists() {
        return Ok(());
    }
    let _ = std::fs::remove_file(new_path(exe));
    std::fs::rename(exe, new_path(exe))?;
    if let Err(e) = std::fs::rename(&old, exe) {
        let _ = std::fs::rename(new_path(exe), exe);
        return Err(e);
    }
    let _ = std::fs::remove_file(new_path(exe));
    Ok(())
}

/// Remove `<exe>.old` and `<exe>.new` from an earlier update. The old process
/// may still be exiting, so this retries for a few seconds on a thread.
pub fn cleanup_later(exe: PathBuf) {
    std::thread::Builder::new()
        .name("huck-update-cleanup".into())
        .spawn(move || {
            let _ = std::fs::remove_file(new_path(&exe));
            let old = old_path(&exe);
            for _ in 0..40 {
                if !old.exists() || std::fs::remove_file(&old).is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        })
        .ok();
}

/// Arguments for the new process: the current ones without `--minimized` and
/// `--after-update=…`, then `--minimized` if the window is hidden and the PID
/// the new process waits for before it takes over the single-instance lock.
pub fn restart_args(current: &[String], minimized: bool, pid: u32) -> Vec<String> {
    let mut a: Vec<String> = current
        .iter()
        .filter(|a| *a != "--minimized" && !a.starts_with("--after-update="))
        .cloned()
        .collect();
    if minimized {
        a.push("--minimized".into());
    }
    a.push(format!("--after-update={pid}"));
    a
}

// ===================================================================== updater

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Fail {
    /// The release has no `.sig` file.
    Unsigned,
    /// The signature does not match the download or this app's key.
    BadSignature,
    /// The release has no exe for us or the download broke off.
    Download,
    /// The exe could not be replaced (no write access to its folder).
    Replace,
    /// The new exe could not be started; the old one was put back.
    Restart,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Phase {
    /// Nothing known (never checked, or the last check failed quietly).
    Idle,
    Checking,
    UpToDate,
    /// `State::release` is newer than this build.
    Available,
    Downloading { done: u64, total: u64 },
    Verifying,
    /// Swapped: the UI starts the new exe and quits.
    Restart,
    Failed(Fail),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct State {
    pub phase: Phase,
    /// The newer release, while one is known.
    pub release: Option<Release>,
    pub checked: Option<DateTime<Local>>,
    /// A check the user started by hand failed (shown quietly in the settings).
    pub manual_failed: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            release: None,
            checked: None,
            manual_failed: false,
        }
    }
}

impl State {
    /// A newer version is known and not installed yet (dot in the UI).
    pub fn available(&self) -> bool {
        self.release.is_some() && !matches!(self.phase, Phase::Restart)
    }
}

pub struct Config {
    pub api: String,
    pub owner: String,
    pub repo: String,
    pub public_key: [u8; 32],
    pub current: Version,
    /// The exe that gets replaced.
    pub exe: PathBuf,
}

impl Config {
    /// Settings of this build: GitHub, `brand.rs`, the running exe.
    pub fn for_app() -> Self {
        Self {
            api: api_base(),
            owner: brand::UPDATE_OWNER.into(),
            repo: brand::UPDATE_REPO.into(),
            public_key: parse_hex32(brand::UPDATE_PUBLIC_KEY).unwrap_or([0; 32]),
            current: Version::current(),
            exe: std::env::current_exe().unwrap_or_default(),
        }
    }
}

type Repaint = Arc<dyn Fn() + Send + Sync>;

struct Inner {
    cfg: Config,
    state: Mutex<State>,
    auto: AtomicBool,
    busy: AtomicBool,
    kick: Notify,
    repaint: Mutex<Option<Repaint>>,
    rt: Option<Handle>,
}

#[derive(Clone)]
pub struct Updater(Arc<Inner>);

impl Updater {
    /// Starts the background loop: check now (if `auto`), then every 6 hours.
    pub fn start(cfg: Config, rt: Handle, auto: bool) -> Self {
        let u = Self::new(cfg, Some(rt.clone()), State::default(), auto);
        let u2 = u.clone();
        rt.spawn(async move { u2.run().await });
        u
    }

    /// Without network and loop (screenshots): just shows `state`.
    pub fn offline(state: State) -> Self {
        Self::new(Config::for_app(), None, state, false)
    }

    fn new(cfg: Config, rt: Option<Handle>, state: State, auto: bool) -> Self {
        Self(Arc::new(Inner {
            cfg,
            state: Mutex::new(state),
            auto: AtomicBool::new(auto),
            busy: AtomicBool::new(false),
            kick: Notify::new(),
            repaint: Mutex::new(None),
            rt,
        }))
    }

    pub fn set_repaint(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.0.repaint.lock() = Some(Arc::new(f));
    }

    fn repaint(&self) {
        let f = self.0.repaint.lock().clone();
        if let Some(f) = f {
            f();
        }
    }

    fn set(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.0.state.lock());
        self.repaint();
    }

    pub fn state(&self) -> State {
        self.0.state.lock().clone()
    }

    pub fn current(&self) -> &Version {
        &self.0.cfg.current
    }

    pub fn exe(&self) -> &Path {
        &self.0.cfg.exe
    }

    /// "Check for updates automatically".
    pub fn set_auto(&self, on: bool) {
        if self.0.auto.swap(on, AO::SeqCst) != on && on {
            self.0.kick.notify_one();
        }
    }

    async fn run(&self) {
        loop {
            if self.0.auto.load(AO::SeqCst) {
                self.check(false).await;
            }
            tokio::select! {
                _ = tokio::time::sleep(CHECK_EVERY) => {}
                _ = self.0.kick.notified() => {}
            }
        }
    }

    /// "Check now" in the settings.
    pub fn check_now(&self) {
        let Some(rt) = self.0.rt.clone() else { return };
        let u = self.clone();
        rt.spawn(async move { u.check(true).await });
    }

    /// One check. Failures stay quiet; a manual one only sets `manual_failed`.
    pub async fn check(&self, manual: bool) {
        if self.0.busy.swap(true, AO::SeqCst) {
            return;
        }
        let before = self.state();
        let installing = matches!(before.phase, Phase::Downloading { .. } | Phase::Verifying | Phase::Restart);
        if installing {
            self.0.busy.store(false, AO::SeqCst);
            return;
        }
        if manual {
            self.set(|s| {
                s.phase = Phase::Checking;
                s.manual_failed = false;
            });
        }
        let c = &self.0.cfg;
        let res = fetch_latest(&c.api, &c.owner, &c.repo).await;
        self.set(|s| match res {
            Ok(rel) if rel.version > c.current => {
                // a failed install stays visible until a newer release shows up
                let same_failed = matches!(s.phase, Phase::Failed(_)) && s.release.as_ref().map(|r| &r.version) == Some(&rel.version);
                if !same_failed {
                    s.phase = Phase::Available;
                }
                s.release = Some(rel);
                s.checked = Some(Local::now());
            }
            Ok(_) => {
                s.phase = Phase::UpToDate;
                s.release = None;
                s.checked = Some(Local::now());
            }
            Err(_) => {
                // quiet: keep what we knew, never show an error for automatic checks
                s.phase = match &before.phase {
                    Phase::Checking => Phase::Idle,
                    p => p.clone(),
                };
                s.manual_failed = manual;
            }
        });
        self.0.busy.store(false, AO::SeqCst);
    }

    /// "Update now": download, verify, swap. Ends in `Phase::Restart` or `Phase::Failed`.
    pub fn install(&self) {
        let Some(rt) = self.0.rt.clone() else { return };
        let u = self.clone();
        rt.spawn(async move { u.install_inner().await });
    }

    pub async fn install_inner(&self) {
        if self.0.busy.swap(true, AO::SeqCst) {
            return;
        }
        let res = self.download_verify_swap().await;
        self.set(|s| {
            s.phase = match res {
                Ok(()) => Phase::Restart,
                Err(f) => Phase::Failed(f),
            }
        });
        self.0.busy.store(false, AO::SeqCst);
    }

    async fn download_verify_swap(&self) -> Result<(), Fail> {
        let Some(rel) = self.state().release else { return Err(Fail::Download) };
        let exe_url = rel.exe_url.clone().ok_or(Fail::Download)?;
        // no signature file: never even download the exe
        let sig_url = rel.sig_url.clone().ok_or(Fail::Unsigned)?;
        self.set(|s| s.phase = Phase::Downloading { done: 0, total: rel.size });
        let sig = download(&sig_url, |_, _| {}).await.map_err(|_| Fail::Download)?;
        let sig = String::from_utf8(sig).map_err(|_| Fail::BadSignature)?;
        let me = self.clone();
        let bytes = download(&exe_url, move |done, total| {
            me.0.state.lock().phase = Phase::Downloading { done, total };
            me.repaint();
        })
        .await
        .map_err(|_| Fail::Download)?;
        self.set(|s| s.phase = Phase::Verifying);
        verify(&self.0.cfg.public_key, &rel.version, &bytes, &sig)?;
        let exe = self.0.cfg.exe.clone();
        tokio::task::spawn_blocking(move || swap(&exe, &bytes))
            .await
            .map_err(|_| Fail::Replace)?
            .map_err(|_| Fail::Replace)
    }

    /// The new exe could not be started: put the old one back.
    pub fn restart_failed(&self) {
        let _ = rollback(&self.0.cfg.exe);
        self.set(|s| s.phase = Phase::Failed(Fail::Restart));
    }

    /// Start the swapped-in exe with the current arguments. The caller quits
    /// right after; the new process waits for this PID to exit.
    pub fn relaunch(&self, minimized: bool) -> std::io::Result<()> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let args = restart_args(&args, minimized, std::process::id());
        std::process::Command::new(&self.0.cfg.exe).args(args).spawn().map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        let v = |s| Version::parse(s).unwrap();
        assert_eq!(v("v1.2.3"), Version { major: 1, minor: 2, patch: 3, pre: None });
        assert!(v("0.1.1") > v("0.1.0"));
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("1.0.0-rc.1"));
        assert!(v("1.0.0-rc.2") > v("1.0.0-rc.1"));
        assert!(v("1.0.0-rc.10") > v("1.0.0-rc.9"));
        assert!(v("1.0.0-beta") > v("1.0.0-1"));
        assert_eq!(v("1.0.0+build.5"), v("1.0.0"));
        assert_eq!(v("v0.2.0").to_string(), "0.2.0");
        for bad in ["", "1", "1.2", "1.2.3.4", "1.x.3", "1.2.3-", "v", "latest", "1..3"] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
        assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn signatures() {
        let secret = [7u8; 32];
        let public = parse_hex32(&public_hex(&secret)).unwrap();
        let v1 = Version::parse("1.2.3").unwrap();
        let v2 = Version::parse("1.2.4").unwrap();
        let exe = b"MZ fake exe bytes".to_vec();
        let sig = sign(&secret, &v1, &exe);
        assert_eq!(verify(&public, &v1, &exe, &sig), Ok(()));
        // other bytes, other version, other key, garbage: all rejected
        let mut other = exe.clone();
        other[3] ^= 1;
        assert_eq!(verify(&public, &v1, &other, &sig), Err(Fail::BadSignature));
        assert_eq!(verify(&public, &v2, &exe, &sig), Err(Fail::BadSignature));
        let other_pub = parse_hex32(&public_hex(&[8u8; 32])).unwrap();
        assert_eq!(verify(&other_pub, &v1, &exe, &sig), Err(Fail::BadSignature));
        assert_eq!(verify(&public, &v1, &exe, ""), Err(Fail::BadSignature));
        assert_eq!(verify(&public, &v1, &exe, "# only a comment\n"), Err(Fail::BadSignature));
        assert_eq!(verify(&public, &v1, &exe, "zz"), Err(Fail::BadSignature));
        // the all-zero key of an unconfigured build never verifies
        assert_eq!(verify(&[0; 32], &v1, &exe, &sig), Err(Fail::BadSignature));
    }

    #[test]
    fn args() {
        let cur = vec!["--minimized".to_string(), "--after-update=12".into(), "--other".into()];
        assert_eq!(restart_args(&cur, false, 99), vec!["--other", "--after-update=99"]);
        assert_eq!(restart_args(&[], true, 5), vec!["--minimized", "--after-update=5"]);
    }

    #[test]
    fn swap_and_rollback() {
        let dir = std::env::temp_dir().join(format!("huck-swap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("huck.exe");
        std::fs::write(&exe, b"old").unwrap();
        swap(&exe, b"new").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        assert_eq!(std::fs::read(old_path(&exe)).unwrap(), b"old");
        assert!(!new_path(&exe).exists());
        rollback(&exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        assert!(!old_path(&exe).exists());
        // a stale .old from an earlier update is replaced
        std::fs::write(old_path(&exe), b"stale").unwrap();
        swap(&exe, b"newer").unwrap();
        assert_eq!(std::fs::read(old_path(&exe)).unwrap(), b"old");
        // missing target: nothing changes, nothing is left behind
        let missing = dir.join("missing.exe");
        assert!(swap(&missing, b"x").is_err());
        assert!(!missing.exists() && !new_path(&missing).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
