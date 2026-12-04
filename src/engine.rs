//! Network engine: iroh endpoint, friends, presence, requests. File transfers
//! live in `transfer.rs`. The UI reads `Model` snapshots and calls the methods here.

use crate::code::{self, Token};
use crate::model::*;
use crate::proto::{self, read_frame, write_frame, Req, Resp, ALPN, CODE_REJECT};
use crate::scan::{self, Fate, KeyState};
use crate::secret::{self, Stored};
use crate::store;
use anyhow::{anyhow, bail, Context as _, Result};
use chrono::Local;
use iroh::endpoint::{presets, Connection, RecvStream, SendStream, VarInt};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointId, SecretKey};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::{oneshot, Notify};
use tokio_util::sync::CancellationToken;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const CALL_TIMEOUT: Duration = Duration::from_secs(25);
const PRESENCE_EVERY: Duration = Duration::from_secs(60);

pub struct Options {
    pub data_dir: PathBuf,
    /// Overrides the download folder (tests, `HUCK_DOWNLOAD_DIR`).
    pub download_override: Option<PathBuf>,
    /// Accept every valid file offer without asking (feature `testhooks` only:
    /// `HUCK_AUTO_ACCEPT`, unattended two-instance run).
    #[cfg(feature = "testhooks")]
    pub auto_accept: bool,
    /// Accept friend requests too (`HUCK_AUTO_ACCEPT=1`; `offers` leaves the sender a stranger).
    #[cfg(feature = "testhooks")]
    pub auto_accept_requests: bool,
    /// VirusTotal API base URL (tests point it at a local mock server).
    pub vt_base: Option<String>,
    /// VirusTotal requests per minute (free key: 4).
    pub vt_per_minute: usize,
    /// Waits between analysis polls after an upload (`None`: about 2 minutes in total).
    pub vt_poll_waits: Option<Vec<Duration>>,
}

impl Options {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            download_override: None,
            #[cfg(feature = "testhooks")]
            auto_accept: false,
            #[cfg(feature = "testhooks")]
            auto_accept_requests: false,
            vt_base: None,
            vt_per_minute: scan::vt::PER_MINUTE,
            vt_poll_waits: None,
        }
    }
}

/// Answer to an incoming offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    Decline,
    Accept,
    /// "Accept without check": no scan after the download.
    AcceptUnchecked,
}

// DPAPI entropy of the stored keys. Frozen (from the former working name Toss):
// changing it makes every stored and migrated key unreadable.
const ID_PURPOSE: &str = "toss-identity-v1";
const VT_PURPOSE: &str = "toss-virustotal-key-v1";

/// Load the iroh identity from `identity.key` (DPAPI). A plaintext file from
/// phase 1 is encrypted in place: the encrypted copy is verified before it
/// atomically replaces the plaintext, so a failure keeps the old identity.
/// An unreadable file is set aside (never overwritten) and a new identity made.
pub(crate) fn load_identity(path: &Path) -> Result<SecretKey> {
    fn key(b: &[u8]) -> Option<SecretKey> {
        let arr: [u8; 32] = b.try_into().ok()?;
        Some(SecretKey::from_bytes(&arr))
    }
    let read = secret::read(path, ID_PURPOSE);
    match read {
        Ok(Stored::Protected(b)) if b.len() == 32 => return Ok(key(&b).expect("32 bytes")),
        Ok(Stored::Plain(b)) if b.len() == 32 => {
            if let Err(e) = secret::write(path, &b, ID_PURPOSE) {
                eprintln!("[huck] identity stays unencrypted for now: {e:#}");
            }
            return Ok(key(&b).expect("32 bytes"));
        }
        Ok(Stored::Missing) => {}
        _ => {
            let aside = path.with_extension(format!("unreadable-{}", Local::now().format("%Y%m%d-%H%M%S")));
            eprintln!("[huck] identity.key unreadable, moved to {}", aside.display());
            std::fs::rename(path, &aside).with_context(|| format!("set aside {}", path.display()))?;
        }
    }
    let k = SecretKey::generate();
    if let Err(e) = secret::write(path, &k.to_bytes(), ID_PURPOSE) {
        eprintln!("[huck] DPAPI failed, identity stored unencrypted: {e:#}");
        store::write_atomic(path, &k.to_bytes())?;
    }
    Ok(k)
}

/// The VirusTotal key from `vt.key` (DPAPI), if any.
fn load_vt_key(path: &Path) -> Option<String> {
    match secret::read(path, VT_PURPOSE) {
        Ok(Stored::Protected(b)) => String::from_utf8(b).ok(),
        Ok(Stored::Plain(b)) => {
            let k = String::from_utf8(b).ok()?.trim().to_string();
            let _ = secret::write(path, k.as_bytes(), VT_PURPOSE);
            Some(k)
        }
        _ => None,
    }
}

type Repaint = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct Engine(pub(crate) Arc<Inner>);

pub(crate) struct Inner {
    pub(crate) data_dir: PathBuf,
    pub(crate) secret: SecretKey,
    pub(crate) my_id: EndpointId,
    pub(crate) model: Mutex<Model>,
    pub(crate) rt: Handle,
    router: Mutex<Option<Router>>,
    endpoint: Mutex<Option<Endpoint>>,
    repaint: Mutex<Option<Repaint>>,
    notices: Mutex<Vec<Notice>>,
    pub(crate) decisions: Mutex<HashMap<u64, oneshot::Sender<Decision>>>,
    pub(crate) cancels: Mutex<HashMap<u64, CancellationToken>>,
    /// "Skip the check" for transfers in their scan phase.
    pub(crate) skips: Mutex<HashMap<u64, CancellationToken>>,
    conns: Mutex<HashMap<EndpointId, Connection>>,
    pub(crate) scan: scan::Service,
    /// In-memory stand-ins for files real-time protection will not let us read (EICAR live test).
    #[cfg(feature = "testhooks")]
    test_blobs: Mutex<HashMap<PathBuf, Vec<u8>>>,
    /// Download folder forced by `Options` or `HUCK_DOWNLOAD_DIR`; settings never replace it.
    download_override: Option<PathBuf>,
    #[cfg(feature = "testhooks")]
    auto_accept: bool,
    #[cfg(feature = "testhooks")]
    auto_accept_requests: bool,
    kick: Notify,
    pub(crate) shutdown: CancellationToken,
    save_lock: Mutex<()>,
    offline: bool,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Engine({})", self.0.my_id.fmt_short())
    }
}

/// Display names: trimmed, no control characters, at most 40 characters.
pub(crate) fn clean_name(s: &str, fallback: &str) -> String {
    let n: String = s
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(40)
        .collect();
    if n.is_empty() {
        fallback.to_string()
    } else {
        n
    }
}

fn short(id: &EndpointId) -> String {
    id.to_string().chars().take(8).collect()
}

impl Engine {
    /// Load (or create) identity and state from the data folder. No network yet.
    pub fn open(opts: Options, rt: Handle) -> Result<Engine> {
        let dir = opts.data_dir.clone();
        std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;

        let secret = load_identity(&dir.join("identity.key"))?;
        let my_id = secret.public();

        let mut p: Persisted = store::load_json(&dir.join("state.json"));
        if code::token_from_hex(&p.token).is_none() {
            p.token = code::token_hex(&code::new_token());
            store::save_json(&dir.join("state.json"), &p)?;
        }
        let settings: Settings = if dir.join("settings.json").exists() {
            store::load_json(&dir.join("settings.json"))
        } else {
            let s = Settings::default();
            store::save_json(&dir.join("settings.json"), &s)?;
            s
        };
        crate::i18n::set_lang(settings.language);
        let mut history: Vec<Transfer> = store::load_json(&dir.join("history.json"));
        for t in history.iter_mut() {
            if t.status.is_active() {
                t.status = Status::Interrupted;
            }
        }
        // leftovers from interrupted downloads
        let _ = std::fs::remove_dir_all(dir.join("quarantine"));

        let override_dir = opts.download_override.clone().or_else(|| {
            std::env::var_os("HUCK_DOWNLOAD_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        });
        let mut vt = scan::vt::Client::new(opts.vt_base.clone(), Some(dir.join("vt-usage.json"))).with_rate(opts.vt_per_minute);
        if let Some(w) = opts.vt_poll_waits.clone() {
            vt = vt.with_poll_waits(w);
        }
        let scan = scan::Service::new(vt);
        let vt_key = load_vt_key(&dir.join("vt.key"));
        let key_state = match &vt_key {
            None => KeyState::Missing,
            Some(_) if settings.vt_key_ok => KeyState::Ok,
            Some(_) => KeyState::Saved,
        };
        scan.vt.set_key(vt_key);
        let defender_found = scan.defender_exe().is_some();
        let model = Model {
            my_id: my_id.to_string(),
            token: p.token,
            vt_key: key_state,
            defender_found,
            download_dir: override_dir
                .clone()
                .or_else(|| settings.download_dir.clone())
                .unwrap_or_else(store::default_download_dir),
            settings,
            contacts: p.contacts,
            requests: p.requests,
            blocked: p.blocked,
            history,
            ..Default::default()
        };
        Ok(Engine(Arc::new(Inner {
            data_dir: dir,
            secret,
            my_id,
            model: Mutex::new(model),
            rt,
            router: Mutex::new(None),
            endpoint: Mutex::new(None),
            repaint: Mutex::new(None),
            notices: Mutex::new(Vec::new()),
            decisions: Mutex::new(HashMap::new()),
            cancels: Mutex::new(HashMap::new()),
            skips: Mutex::new(HashMap::new()),
            conns: Mutex::new(HashMap::new()),
            scan,
            #[cfg(feature = "testhooks")]
            test_blobs: Mutex::new(HashMap::new()),
            download_override: override_dir,
            #[cfg(feature = "testhooks")]
            auto_accept: opts.auto_accept,
            #[cfg(feature = "testhooks")]
            auto_accept_requests: opts.auto_accept_requests,
            kick: Notify::new(),
            shutdown: CancellationToken::new(),
            save_lock: Mutex::new(()),
            offline: false,
        })))
    }

    /// Engine without network around a given model (screenshots, previews).
    pub fn offline(model: Model, rt: Handle) -> Engine {
        let secret = SecretKey::generate();
        let my_id = secret.public();
        let scan = scan::Service::new(scan::vt::Client::new(None, None));
        let override_dir = Some(model.download_dir.clone());
        Engine(Arc::new(Inner {
            data_dir: std::env::temp_dir().join("huck-offline"),
            secret,
            my_id,
            model: Mutex::new(model),
            rt,
            router: Mutex::new(None),
            endpoint: Mutex::new(None),
            repaint: Mutex::new(None),
            notices: Mutex::new(Vec::new()),
            decisions: Mutex::new(HashMap::new()),
            cancels: Mutex::new(HashMap::new()),
            skips: Mutex::new(HashMap::new()),
            conns: Mutex::new(HashMap::new()),
            scan,
            #[cfg(feature = "testhooks")]
            test_blobs: Mutex::new(HashMap::new()),
            download_override: override_dir,
            #[cfg(feature = "testhooks")]
            auto_accept: false,
            #[cfg(feature = "testhooks")]
            auto_accept_requests: false,
            kick: Notify::new(),
            shutdown: CancellationToken::new(),
            save_lock: Mutex::new(()),
            offline: true,
        }))
    }

    pub fn data_dir(&self) -> &Path {
        &self.0.data_dir
    }

    pub fn id(&self) -> EndpointId {
        self.0.my_id
    }

    /// Bind the iroh endpoint and start accepting and presence checks.
    pub fn start(&self) {
        if self.0.offline {
            return;
        }
        let eng = self.clone();
        self.0.rt.spawn(async move {
            if let Err(e) = eng.bind().await {
                eng.update(|m| m.net = NetState::Failed(format!("{e:#}")));
                return;
            }
            let e2 = eng.clone();
            eng.0.rt.spawn(async move { e2.presence_loop().await });
            if let Some(ep) = eng.endpoint() {
                tokio::select! {
                    _ = ep.online() => eng.update(|m| m.net = NetState::Online),
                    _ = eng.0.shutdown.cancelled() => {}
                }
            }
        });
    }

    async fn bind(&self) -> Result<()> {
        let ep = Endpoint::builder(presets::N0)
            .secret_key(self.0.secret.clone())
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .map_err(|e| anyhow!("{e}"))?;
        let router = Router::builder(ep.clone())
            .accept(ALPN, Handler(self.clone()))
            .spawn();
        *self.0.endpoint.lock() = Some(ep);
        *self.0.router.lock() = Some(router);
        Ok(())
    }

    /// Wait until the endpoint is bound and reachable through a relay.
    pub async fn wait_online(&self, max: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < max {
            if self.with(|m| m.net == NetState::Online) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        false
    }

    pub async fn shutdown(&self) {
        self.0.shutdown.cancel();
        let tokens: Vec<_> = self.0.cancels.lock().values().cloned().collect();
        for t in tokens {
            t.cancel();
        }
        let router = self.0.router.lock().take();
        if let Some(r) = router {
            let _ = tokio::time::timeout(Duration::from_secs(3), r.shutdown()).await;
        }
    }

    // ------------------------------------------------------------ model access

    pub fn set_repaint(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.0.repaint.lock() = Some(Arc::new(f));
    }

    pub(crate) fn repaint(&self) {
        let f = self.0.repaint.lock().clone();
        if let Some(f) = f {
            f();
        }
    }

    pub fn with<R>(&self, f: impl FnOnce(&Model) -> R) -> R {
        f(&self.0.model.lock())
    }

    pub fn snapshot(&self) -> Model {
        self.0.model.lock().clone()
    }

    /// Mutate the model and wake the UI.
    pub(crate) fn update<R>(&self, f: impl FnOnce(&mut Model) -> R) -> R {
        let r = f(&mut self.0.model.lock());
        self.repaint();
        r
    }

    pub(crate) fn notice(&self, n: Notice) {
        self.0.notices.lock().push(n);
        self.repaint();
    }

    pub fn take_notices(&self) -> Vec<Notice> {
        std::mem::take(&mut *self.0.notices.lock())
    }

    pub(crate) fn save_state(&self) {
        if self.0.offline {
            return;
        }
        let p = self.with(|m| Persisted {
            token: m.token.clone(),
            contacts: m.contacts.clone(),
            requests: m.requests.clone(),
            blocked: m.blocked.clone(),
        });
        let _g = self.0.save_lock.lock();
        let _ = store::save_json(&self.0.data_dir.join("state.json"), &p);
    }

    pub(crate) fn save_history(&self) {
        if self.0.offline {
            return;
        }
        let h = self.with(|m| m.history.clone());
        let _g = self.0.save_lock.lock();
        let _ = store::save_json(&self.0.data_dir.join("history.json"), &h);
    }

    fn save_settings(&self) {
        if self.0.offline {
            return;
        }
        let s = self.with(|m| m.settings.clone());
        let _g = self.0.save_lock.lock();
        let _ = store::save_json(&self.0.data_dir.join("settings.json"), &s);
    }

    pub(crate) fn my_name(&self) -> String {
        self.with(|m| m.settings.display_name.clone())
    }

    fn my_token(&self) -> Option<Token> {
        self.with(|m| code::token_from_hex(&m.token))
    }

    pub(crate) fn token_valid(&self, hex: &str) -> bool {
        let allowed = self.with(|m| m.settings.allow_requests);
        match (allowed, self.my_token(), code::token_from_hex(hex)) {
            (true, Some(mine), Some(theirs)) => code::token_eq(&mine, &theirs),
            _ => false,
        }
    }

    // ------------------------------------------------------------ public commands

    /// The invitation code. Only ever goes to the clipboard, never on screen.
    pub fn my_code(&self) -> String {
        let t = self.my_token().unwrap_or([0; code::TOKEN_LEN]);
        code::encode(&self.0.my_id, &t)
    }

    /// Swap the invitation token. Old codes stop working; friends stay.
    pub fn renew_code(&self) {
        self.update(|m| m.token = code::token_hex(&code::new_token()));
        self.save_state();
    }

    pub fn set_settings(&self, s: Settings) {
        crate::i18n::set_lang(s.language);
        self.update(|m| {
            if self.0.download_override.is_none() {
                m.download_dir = s
                    .download_dir
                    .clone()
                    .unwrap_or_else(store::default_download_dir);
            }
            // the key check result belongs to the engine, not to the settings page
            let ok = m.settings.vt_key_ok;
            m.settings = s;
            m.settings.vt_key_ok = ok;
        });
        self.save_settings();
    }

    /// Only for tests: force the download folder.
    pub fn set_download_dir(&self, p: PathBuf) {
        self.update(|m| m.download_dir = p);
    }

    pub fn clear_add_status(&self) {
        self.update(|m| m.add_status = None);
    }

    /// Paste a friend's code: connect and send a friend request.
    pub fn add_friend(&self, code_str: &str) {
        let (id, token) = match code::decode(code_str) {
            Ok(v) => v,
            Err(_) => {
                self.update(|m| m.add_status = Some(AddStatus::Invalid));
                return;
            }
        };
        if id == self.0.my_id {
            self.update(|m| m.add_status = Some(AddStatus::OwnCode));
            return;
        }
        let pid = id.to_string();
        if let Some(name) = self.with(|m| m.contact(&pid).filter(|c| c.kind == ContactKind::Friend).map(|c| c.name.clone())) {
            self.update(|m| m.add_status = Some(AddStatus::Friends(name)));
            return;
        }
        self.update(|m| {
            m.blocked.retain(|b| b.id != pid);
            m.add_status = Some(AddStatus::Sending);
        });
        let eng = self.clone();
        self.0.rt.spawn(async move {
            let req = Req::FriendRequest {
                token: code::token_hex(&token),
                name: eng.my_name(),
            };
            let res = eng.call(id, &req, CALL_TIMEOUT).await;
            let status = match res {
                Ok(Resp::RequestReceived { name }) => {
                    let name = clean_name(&name, &short(&id));
                    eng.upsert_contact(&pid, &name, ContactKind::Outgoing, Some(code::token_hex(&token)));
                    AddStatus::Sent(name)
                }
                Ok(Resp::Friends { name }) => {
                    let name = clean_name(&name, &short(&id));
                    eng.upsert_contact(&pid, &name, ContactKind::Friend, None);
                    eng.set_presence(&pid, true, None);
                    AddStatus::Friends(name)
                }
                _ => AddStatus::Failed,
            };
            eng.update(|m| m.add_status = Some(status));
            eng.save_state();
        });
    }

    pub fn accept_request(&self, pid: &str) {
        let Some(req) = self.with(|m| m.requests.iter().find(|r| r.id == pid).cloned()) else {
            return;
        };
        self.update(|m| {
            m.requests.retain(|r| r.id != pid);
        });
        self.upsert_contact(pid, &req.name, ContactKind::Friend, None);
        self.update(|m| {
            if let Some(c) = m.contacts.iter_mut().find(|c| c.id == pid) {
                c.notify_pending = true;
            }
        });
        self.save_state();
        self.spawn_notify_accept(pid.to_string());
    }

    pub fn decline_request(&self, pid: &str) {
        self.update(|m| m.requests.retain(|r| r.id != pid));
        self.save_state();
    }

    /// Promote a "new, not saved" contact to friend and tell them.
    pub fn save_contact(&self, pid: &str) {
        let changed = self.update(|m| {
            m.requests.retain(|r| r.id != pid);
            match m.contacts.iter_mut().find(|c| c.id == pid) {
                Some(c) if c.kind != ContactKind::Friend => {
                    c.kind = ContactKind::Friend;
                    c.notify_pending = true;
                    true
                }
                _ => false,
            }
        });
        if changed {
            self.save_state();
            self.spawn_notify_accept(pid.to_string());
        }
    }

    pub fn remove_contact(&self, pid: &str) {
        self.update(|m| {
            m.contacts.retain(|c| c.id != pid);
            m.presence.remove(pid);
        });
        self.save_state();
    }

    pub fn block(&self, pid: &str) {
        let name = self.with(|m| m.name_of(pid));
        let active: Vec<u64> = self.update(|m| {
            m.contacts.retain(|c| c.id != pid);
            m.requests.retain(|r| r.id != pid);
            m.presence.remove(pid);
            if !m.is_blocked(pid) {
                m.blocked.push(Blocked {
                    id: pid.to_string(),
                    name,
                });
            }
            m.history
                .iter()
                .filter(|t| t.peer == pid && t.status.is_active())
                .map(|t| t.id)
                .collect()
        });
        for id in active {
            self.cancel(id);
        }
        if let Ok(id) = EndpointId::from_str(pid) {
            if let Some(c) = self.0.conns.lock().remove(&id) {
                c.close(VarInt::from_u32(CODE_REJECT), b"");
            }
        }
        self.save_state();
    }

    pub fn unblock(&self, pid: &str) {
        self.update(|m| m.blocked.retain(|b| b.id != pid));
        self.save_state();
    }

    /// Answer a pending incoming offer (accepting means: scan as the policy says).
    pub fn decide(&self, tid: u64, accept: bool) {
        if let Some(tx) = self.0.decisions.lock().remove(&tid) {
            let _ = tx.send(if accept { Decision::Accept } else { Decision::Decline });
        }
    }

    /// "Accept without check": the file goes straight to the download folder.
    pub fn accept_unchecked(&self, tid: u64) {
        if let Some(tx) = self.0.decisions.lock().remove(&tid) {
            let _ = tx.send(Decision::AcceptUnchecked);
        }
    }

    /// "Skip the check" while Defender or the upload runs: move the files now.
    pub fn skip_scan(&self, tid: u64) {
        if let Some(c) = self.0.skips.lock().get(&tid) {
            c.cancel();
        }
    }

    /// Cancel a transfer in either direction (declines while it waits).
    pub fn cancel(&self, tid: u64) {
        if let Some(tx) = self.0.decisions.lock().remove(&tid) {
            let _ = tx.send(Decision::Decline);
            return;
        }
        if let Some(c) = self.0.cancels.lock().get(&tid) {
            c.cancel();
        }
    }

    /// Single files of a transfer still kept in quarantine after a threat
    /// (files inside a kept folder are handled with their folder).
    fn kept(&self, tid: u64) -> Vec<(usize, PathBuf, String)> {
        self.with(|m| {
            m.transfer(tid)
                .map(|t| {
                    t.files
                        .iter()
                        .enumerate()
                        .filter(|(_, f)| f.rel.is_none())
                        .filter(|(_, f)| matches!(f.fate, None | Some(Fate::Blocked)) && f.scan.as_ref().is_some_and(|s| s.is_threat()))
                        .filter_map(|(i, f)| f.path.clone().map(|p| (i, p, f.name.clone())))
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    /// Kept folders of a transfer: index, folder in quarantine, name, file indices.
    fn kept_folders(&self, tid: u64) -> Vec<(usize, PathBuf, String, Vec<usize>)> {
        self.with(|m| {
            let Some(t) = m.transfer(tid) else { return Vec::new() };
            t.folders
                .iter()
                .enumerate()
                .filter(|(_, f)| f.kept)
                .filter(|(k, _)| t.folder_files(*k).all(|(_, x)| matches!(x.fate, None | Some(Fate::Blocked))))
                .filter_map(|(k, f)| f.path.clone().map(|p| (k, p, f.name.clone(), t.folder_files(k).map(|(i, _)| i).collect())))
                .collect()
        })
    }

    fn set_fates(&self, tid: u64, fates: Vec<(usize, Fate, Option<PathBuf>)>) {
        self.update(|m| {
            if let Some(t) = m.transfer_mut(tid) {
                for (i, fate, path) in fates {
                    if let Some(f) = t.files.get_mut(i) {
                        f.fate = Some(fate);
                        f.path = path;
                    }
                }
            }
        });
        self.save_history();
    }

    fn set_folder(&self, tid: u64, k: usize, path: Option<PathBuf>, kept: bool) {
        self.update(|m| {
            if let Some(f) = m.transfer_mut(tid).and_then(|t| t.folders.get_mut(k)) {
                f.path = path;
                f.kept = kept;
            }
        });
    }

    /// Delete the flagged files of a transfer from quarantine (each sits in
    /// its own folder under `quarantine-kept`; a kept folder goes as a whole).
    pub fn delete_kept(&self, tid: u64) {
        let kept = self.kept(tid);
        let folders = self.kept_folders(tid);
        let root = self.0.data_dir.join("quarantine-kept");
        let eng = self.clone();
        self.0.rt.spawn_blocking(move || {
            let mut fates = Vec::new();
            for (i, p, _) in kept {
                let fate = match std::fs::remove_file(&p) {
                    Ok(()) => Fate::Deleted,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Fate::Gone,
                    Err(_) => continue,
                };
                if let Some(dir) = p.parent().filter(|d| d.starts_with(&root)) {
                    let _ = std::fs::remove_dir(dir);
                }
                fates.push((i, fate, None));
            }
            for (k, p, _, members) in folders {
                // the holder folder `<tid>-d<k>` around the sent folder
                let holder = p.parent().filter(|d| d.starts_with(&root)).map(Path::to_path_buf).unwrap_or(p.clone());
                match std::fs::remove_dir_all(&holder) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        eprintln!("[huck] delete {}: {e}", holder.display());
                        continue;
                    }
                }
                fates.extend(members.into_iter().map(|i| (i, Fate::Deleted, None)));
                eng.set_folder(tid, k, None, true);
            }
            eng.set_fates(tid, fates);
        });
    }

    /// "Release anyway": move the flagged files to the download folder. Fails
    /// (fate `Blocked`) while Defender's real-time protection blocks the file.
    /// A kept folder moves as a whole.
    pub fn release_kept(&self, tid: u64) {
        let kept = self.kept(tid);
        let folders = self.kept_folders(tid);
        let dl = self.with(|m| m.download_dir.clone());
        let root = self.0.data_dir.join("quarantine-kept");
        let eng = self.clone();
        let rels: Vec<Option<String>> = self.with(|m| m.transfer(tid).map(|t| t.files.iter().map(|f| f.rel.clone()).collect()).unwrap_or_default());
        self.0.rt.spawn_blocking(move || {
            let mut fates = Vec::new();
            for (i, p, name) in kept {
                if !p.exists() {
                    fates.push((i, Fate::Gone, None));
                    continue;
                }
                match crate::transfer::move_unique(&p, &dl, &name) {
                    Ok(dst) => {
                        if let Some(dir) = p.parent().filter(|d| d.starts_with(&root)) {
                            let _ = std::fs::remove_dir(dir);
                        }
                        fates.push((i, Fate::Released, Some(dst)));
                    }
                    Err(e) => {
                        eprintln!("[huck] release {}: {e}", p.display());
                        fates.push((i, Fate::Blocked, Some(p)));
                    }
                }
            }
            for (k, p, name, members) in folders {
                match crate::transfer::move_dir_unique(&p, &dl, &name) {
                    Ok(dst) => {
                        if let Some(dir) = p.parent().filter(|d| d.starts_with(&root)) {
                            let _ = std::fs::remove_dir(dir);
                        }
                        for i in members {
                            let rest = rels.get(i).cloned().flatten().and_then(|r| r.split_once('/').map(|x| x.1.to_string())).unwrap_or_default();
                            fates.push((i, Fate::Released, Some(crate::relpath::join(&dst, &rest))));
                        }
                        eng.set_folder(tid, k, Some(dst), true);
                    }
                    Err(e) => {
                        eprintln!("[huck] release {}: {e}", p.display());
                        fates.extend(members.into_iter().map(|i| (i, Fate::Blocked, None)));
                    }
                }
            }
            eng.set_fates(tid, fates);
        });
    }

    // ------------------------------------------------------------ VirusTotal key

    /// The stored key (settings field; hidden behind the eye there).
    pub fn vt_key(&self) -> String {
        self.0.scan.vt.key_text()
    }

    /// Store (DPAPI) and check a new key; an empty string removes it.
    pub fn set_vt_key(&self, key: &str) {
        let key: String = key.chars().filter(|c| !c.is_whitespace()).collect();
        if key == self.vt_key() && !matches!(self.with(|m| m.vt_key.clone()), KeyState::StoreFailed) {
            return;
        }
        let path = self.0.data_dir.join("vt.key");
        if key.is_empty() {
            if !self.0.offline {
                let _ = std::fs::remove_file(&path);
            }
            self.0.scan.vt.set_key(None);
            self.note_key_state(KeyState::Missing);
            return;
        }
        if !self.0.offline && secret::write(&path, key.as_bytes(), VT_PURPOSE).is_err() {
            self.update(|m| m.vt_key = KeyState::StoreFailed);
            return;
        }
        self.0.scan.vt.set_key(Some(key.clone()));
        self.note_key_state(KeyState::Checking);
        let eng = self.clone();
        self.0.rt.spawn(async move {
            let st = match eng.0.scan.vt.check_key(&key).await {
                Ok(()) => KeyState::Ok,
                Err(scan::vt::VtErr::BadKey) => KeyState::Bad,
                Err(scan::vt::VtErr::Busy) | Err(scan::vt::VtErr::DailyLimit) => KeyState::Busy,
                Err(e) => KeyState::Offline(format!("{e:?}")),
            };
            // the key may have changed meanwhile
            if eng.vt_key() == key {
                eng.note_key_state(st);
            }
        });
    }

    /// Remember how the key did (settings line "key works").
    pub(crate) fn note_key_state(&self, st: KeyState) {
        let ok = st == KeyState::Ok;
        let changed = self.update(|m| {
            m.vt_key = st;
            let c = m.settings.vt_key_ok != ok;
            m.settings.vt_key_ok = ok;
            c
        });
        if changed {
            self.save_settings();
        }
    }

    /// Send in-memory bytes under `path` (EICAR live test; Defender's real-time
    /// protection blocks reading such a file from disk). Feature `testhooks` only.
    #[cfg(feature = "testhooks")]
    pub fn add_test_blob(&self, path: PathBuf, bytes: Vec<u8>) {
        self.0.test_blobs.lock().insert(path, bytes);
    }

    /// In-memory test file for `path` (always `None` without `testhooks`).
    pub(crate) fn test_blob(&self, _path: &Path) -> Option<Vec<u8>> {
        #[cfg(feature = "testhooks")]
        return self.0.test_blobs.lock().get(_path).cloned();
        #[cfg(not(feature = "testhooks"))]
        None
    }

    /// Accept offers without asking (always `false` without `testhooks`).
    pub(crate) fn auto_accept(&self) -> bool {
        #[cfg(feature = "testhooks")]
        return self.0.auto_accept;
        #[cfg(not(feature = "testhooks"))]
        false
    }

    /// Accept friend requests without asking (always `false` without `testhooks`).
    pub(crate) fn auto_accept_requests(&self) -> bool {
        #[cfg(feature = "testhooks")]
        return self.0.auto_accept_requests;
        #[cfg(not(feature = "testhooks"))]
        false
    }

    pub fn send_files(&self, pid: &str, paths: Vec<PathBuf>) {
        if self.0.offline || paths.is_empty() {
            return;
        }
        let eng = self.clone();
        let pid = pid.to_string();
        self.0.rt.spawn(async move { crate::transfer::send(eng, pid, paths).await });
    }

    /// Re-check who is online now (e.g. when the window opens).
    pub fn refresh_presence(&self) {
        self.0.kick.notify_one();
    }

    // ------------------------------------------------------------ helpers

    pub(crate) fn upsert_contact(&self, pid: &str, name: &str, kind: ContactKind, token: Option<String>) {
        self.update(|m| match m.contacts.iter_mut().find(|c| c.id == pid) {
            Some(c) => {
                c.name = name.to_string();
                // never downgrade a friend
                if c.kind != ContactKind::Friend {
                    c.kind = kind;
                }
                if token.is_some() {
                    c.token = token;
                }
            }
            None => m.contacts.push(Contact {
                id: pid.to_string(),
                name: name.to_string(),
                kind,
                added: Local::now(),
                token,
                notify_pending: false,
            }),
        });
    }

    pub(crate) fn set_presence(&self, pid: &str, online: bool, relay: Option<bool>) {
        self.update(|m| {
            let p = m.presence.entry(pid.to_string()).or_default();
            p.online = online;
            if relay.is_some() || !online {
                p.relay = relay;
            }
            p.checked = Some(Instant::now());
        });
    }

    fn rename_contact(&self, pid: &str, name: &str) {
        let changed = self.update(|m| match m.contacts.iter_mut().find(|c| c.id == pid) {
            Some(c) if c.name != name => {
                c.name = name.to_string();
                true
            }
            _ => false,
        });
        if changed {
            self.save_state();
        }
    }

    fn spawn_notify_accept(&self, pid: String) {
        let eng = self.clone();
        self.0.rt.spawn(async move { eng.notify_accept(&pid).await });
    }

    async fn notify_accept(&self, pid: &str) {
        let Ok(id) = EndpointId::from_str(pid) else { return };
        let req = Req::FriendAccepted { name: self.my_name() };
        if let Ok(Resp::Friends { name }) = self.call(id, &req, CALL_TIMEOUT).await {
            let name = clean_name(&name, &short(&id));
            self.update(|m| {
                if let Some(c) = m.contacts.iter_mut().find(|c| c.id == pid) {
                    c.notify_pending = false;
                    c.name = name;
                }
            });
            self.save_state();
            self.note_conn_path(pid, id);
        }
    }

    pub(crate) fn endpoint(&self) -> Option<Endpoint> {
        self.0.endpoint.lock().clone()
    }

    /// Cached connection or a fresh one (which also gets a serve loop, so the
    /// peer can open streams back to us on it).
    pub(crate) async fn connect(&self, peer: EndpointId) -> Result<(Connection, bool)> {
        let cached = self.0.conns.lock().get(&peer).cloned();
        if let Some(c) = cached {
            if c.close_reason().is_none() {
                return Ok((c, true));
            }
            self.0.conns.lock().remove(&peer);
        }
        let ep = self.endpoint().ok_or_else(|| anyhow!("not started"))?;
        let conn = tokio::time::timeout(CONNECT_TIMEOUT, ep.connect(peer, ALPN))
            .await
            .map_err(|_| anyhow!("connect timeout"))?
            .map_err(|e| anyhow!("{e}"))?;
        self.0.conns.lock().insert(peer, conn.clone());
        let eng = self.clone();
        let c2 = conn.clone();
        self.0.rt.spawn(async move { eng.serve_conn(c2, true).await });
        Ok((conn, false))
    }

    pub(crate) fn forget_conn(&self, peer: EndpointId, conn: &Connection) {
        let mut map = self.0.conns.lock();
        if map.get(&peer).is_some_and(|c| c.stable_id() == conn.stable_id()) {
            map.remove(&peer);
        }
    }

    /// Open a bi stream to `peer`, retrying once with a fresh connection if a
    /// cached one turned out to be dead.
    pub(crate) async fn open_stream(&self, peer: EndpointId) -> Result<(Connection, SendStream, RecvStream, bool)> {
        let (conn, cached) = self.connect(peer).await?;
        match conn.open_bi().await {
            Ok((s, r)) => Ok((conn, s, r, cached)),
            Err(e) => {
                self.forget_conn(peer, &conn);
                if !cached {
                    return Err(anyhow!("{e}"));
                }
                let (conn, _) = self.connect(peer).await?;
                let (s, r) = conn.open_bi().await.map_err(|e| anyhow!("{e}"))?;
                Ok((conn, s, r, false))
            }
        }
    }

    /// One request/response round trip on a new stream.
    pub(crate) async fn call(&self, peer: EndpointId, req: &Req, t: Duration) -> Result<Resp> {
        for attempt in 0..2 {
            let (conn, mut s, mut r, cached) = self.open_stream(peer).await?;
            let res = tokio::time::timeout(t, async {
                write_frame(&mut s, req).await?;
                let resp: Resp = read_frame(&mut r).await?;
                let _ = s.finish();
                anyhow::Ok(resp)
            })
            .await;
            match res {
                Ok(Ok(resp)) => {
                    self.note_conn_path(&peer.to_string(), peer);
                    return Ok(resp);
                }
                Ok(Err(e)) => {
                    self.forget_conn(peer, &conn);
                    if !(cached && attempt == 0) {
                        return Err(e);
                    }
                }
                Err(_) => {
                    self.forget_conn(peer, &conn);
                    bail!("timeout");
                }
            }
        }
        bail!("unreachable")
    }

    /// Record whether the current connection to a peer goes direct or via relay.
    pub(crate) fn note_conn_path(&self, pid: &str, peer: EndpointId) {
        let conn = self.0.conns.lock().get(&peer).cloned();
        let Some(conn) = conn else { return };
        let relay = conn
            .paths()
            .iter()
            .find(|p| p.is_selected())
            .map(|p| p.is_relay());
        let is_friend = self.with(|m| m.is_friend(pid));
        if is_friend {
            self.set_presence(pid, true, relay);
        }
    }

    pub(crate) fn reject(conn: &Connection) {
        conn.close(VarInt::from_u32(CODE_REJECT), b"");
    }

    // ------------------------------------------------------------ serving

    async fn serve_conn(&self, conn: Connection, outbound: bool) {
        let peer = conn.remote_id();
        let pid = peer.to_string();
        if self.with(|m| m.is_blocked(&pid)) {
            Self::reject(&conn);
            return;
        }
        if !outbound && self.with(|m| m.contact(&pid).is_some()) {
            self.0.conns.lock().entry(peer).or_insert_with(|| conn.clone());
        }
        loop {
            tokio::select! {
                r = conn.accept_bi() => match r {
                    Ok((s, r)) => {
                        let eng = self.clone();
                        let c = conn.clone();
                        self.0.rt.spawn(async move { eng.handle_stream(c, s, r).await });
                    }
                    Err(_) => break,
                },
                _ = self.0.shutdown.cancelled() => break,
            }
        }
        self.forget_conn(peer, &conn);
    }

    async fn handle_stream(&self, conn: Connection, mut s: SendStream, mut r: RecvStream) {
        let peer = conn.remote_id();
        let pid = peer.to_string();
        if self.with(|m| m.is_blocked(&pid)) {
            Self::reject(&conn);
            return;
        }
        let req: Req = match tokio::time::timeout(Duration::from_secs(20), read_frame(&mut r)).await {
            Ok(Ok(v)) => v,
            _ => {
                Self::reject(&conn);
                return;
            }
        };
        let fallback = short(&peer);
        match req {
            Req::FriendRequest { token, name } => {
                let name = clean_name(&name, &fallback);
                self.on_friend_request(conn, s, &pid, &token, name).await;
            }
            Req::FriendAccepted { name } => {
                let name = clean_name(&name, &fallback);
                let known = self.with(|m| m.contact(&pid).is_some());
                if !known {
                    Self::reject(&conn);
                    return;
                }
                self.update(|m| m.requests.retain(|r| r.id != pid));
                self.upsert_contact(&pid, &name, ContactKind::Friend, None);
                self.save_state();
                let _ = write_frame(&mut s, &Resp::Friends { name: self.my_name() }).await;
                let _ = s.finish();
                self.cache_conn(peer, &conn);
                self.note_conn_path(&pid, peer);
            }
            Req::Ping { name } => {
                if !self.with(|m| m.is_friend(&pid)) {
                    Self::reject(&conn);
                    return;
                }
                self.rename_contact(&pid, &clean_name(&name, &fallback));
                let _ = write_frame(&mut s, &Resp::Pong { name: self.my_name() }).await;
                let _ = s.finish();
                self.cache_conn(peer, &conn);
                self.note_conn_path(&pid, peer);
            }
            Req::Offer { name, token, files, dirs } => {
                let name = clean_name(&name, &fallback);
                crate::transfer::receive(self.clone(), conn, s, r, pid, name, token, files, dirs).await;
            }
        }
    }

    pub(crate) fn cache_conn(&self, peer: EndpointId, conn: &Connection) {
        self.0.conns.lock().entry(peer).or_insert_with(|| conn.clone());
    }

    async fn on_friend_request(&self, conn: Connection, mut s: SendStream, pid: &str, token: &str, name: String) {
        if !self.token_valid(token) {
            Self::reject(&conn);
            return;
        }
        let kind = self.with(|m| m.contact(pid).map(|c| c.kind));
        let peer = conn.remote_id();
        match kind {
            Some(ContactKind::Friend) | Some(ContactKind::Outgoing) => {
                // already friends, or both entered each other's code
                self.upsert_contact(pid, &name, ContactKind::Friend, None);
                self.save_state();
                let _ = write_frame(&mut s, &Resp::Friends { name: self.my_name() }).await;
                let _ = s.finish();
                self.cache_conn(peer, &conn);
                self.note_conn_path(pid, peer);
            }
            _ => {
                let fresh = self.update(|m| match m.requests.iter_mut().find(|r| r.id == pid) {
                    Some(r) => {
                        r.name = name.clone();
                        false
                    }
                    None => {
                        m.requests.push(Request {
                            id: pid.to_string(),
                            name: name.clone(),
                            at: Local::now(),
                        });
                        true
                    }
                });
                self.save_state();
                let _ = write_frame(&mut s, &Resp::RequestReceived { name: self.my_name() }).await;
                let _ = s.finish();
                self.cache_conn(peer, &conn);
                if self.auto_accept_requests() {
                    self.accept_request(pid);
                } else if fresh {
                    self.notice(Notice::Request(pid.to_string()));
                }
            }
        }
    }

    // ------------------------------------------------------------ presence

    async fn presence_loop(&self) {
        loop {
            self.ping_all().await;
            tokio::select! {
                _ = tokio::time::sleep(PRESENCE_EVERY) => {}
                _ = self.0.kick.notified() => {}
                _ = self.0.shutdown.cancelled() => return,
            }
        }
    }

    async fn ping_all(&self) {
        let (friends, pending): (Vec<String>, Vec<String>) = self.with(|m| {
            (
                m.contacts
                    .iter()
                    .filter(|c| c.kind == ContactKind::Friend && !c.notify_pending)
                    .map(|c| c.id.clone())
                    .collect(),
                m.contacts
                    .iter()
                    .filter(|c| c.notify_pending)
                    .map(|c| c.id.clone())
                    .collect(),
            )
        });
        let mut tasks = Vec::new();
        for pid in friends {
            let eng = self.clone();
            tasks.push(self.0.rt.spawn(async move { eng.ping(&pid).await }));
        }
        for pid in pending {
            let eng = self.clone();
            tasks.push(self.0.rt.spawn(async move { eng.notify_accept(&pid).await }));
        }
        for t in tasks {
            let _ = t.await;
        }
    }

    async fn ping(&self, pid: &str) {
        let Ok(id) = EndpointId::from_str(pid) else { return };
        let req = Req::Ping { name: self.my_name() };
        match self.call(id, &req, Duration::from_secs(15)).await {
            Ok(Resp::Pong { name }) => {
                self.rename_contact(pid, &clean_name(&name, &short(&id)));
                self.note_conn_path(pid, id);
            }
            _ => self.set_presence(pid, false, None),
        }
    }
}

/// Router glue: every incoming `huck/1` connection gets a serve loop.
#[derive(Clone)]
struct Handler(Engine);

impl std::fmt::Debug for Handler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HuckHandler")
    }
}

impl ProtocolHandler for Handler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        self.0.serve_conn(connection, false).await;
        Ok(())
    }
}

// keep the proto module referenced for docs
#[allow(unused_imports)]
use proto::OfferFile as _OfferFile;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_migrates_to_dpapi() {
        let dir = std::env::temp_dir().join(format!("huck-id-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("identity.key");
        // phase 1 file: 32 plaintext bytes
        let old = SecretKey::generate();
        std::fs::write(&path, old.to_bytes()).unwrap();
        let k = load_identity(&path).unwrap();
        assert_eq!(k.public(), old.public(), "same identity after migration");
        let raw = std::fs::read(&path).unwrap();
        assert!(raw.starts_with(secret::MAGIC), "encrypted now");
        assert!(!raw.windows(32).any(|w| w == old.to_bytes()), "no plaintext left");
        assert_eq!(load_identity(&path).unwrap().public(), old.public(), "loads again");
        // a damaged file is set aside, never overwritten
        let mut broken = secret::MAGIC.to_vec();
        broken.extend_from_slice(b"garbage");
        std::fs::write(&path, &broken).unwrap();
        let fresh = load_identity(&path).unwrap();
        assert_ne!(fresh.public(), old.public());
        let aside: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("unreadable"))
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(std::fs::read(aside[0].path()).unwrap(), broken);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
