//! The UI process's line to the service: the latest snapshot, events and a
//! command channel over the named pipe (`huck::ipc`). The UI keeps no truth of
//! its own; a few commands are applied locally right away (settings, VirusTotal
//! key, clearing the add status, read marks) until the service has confirmed
//! them, so switches do not flicker back for a frame.
//!
//! `Link::offline` serves `--shot` mode: sample data, commands go nowhere.

use super::Signals;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use huck::ipc::{self, Cmd, Event, Snapshot, ToService, ToUi, UiStatus};
use huck::model::{Model, Notice, Settings};
use huck::update::{self, Version};

type Repaint = Arc<dyn Fn() + Send + Sync>;

/// What the service asked for since the last pass.
#[derive(Default, Debug)]
pub struct Events {
    /// Bring the main window up.
    pub show: bool,
    /// Main window with the settings.
    pub settings: bool,
    /// Tray clicks (icon rectangle each), in order: open or close the popup.
    pub popups: Vec<Option<[i32; 4]>>,
    pub notices: Vec<Notice>,
}

/// A command applied locally until the service acknowledged it.
enum Opt {
    Settings(Settings),
    ClearAdd,
    VtKey(String),
    Read(String),
}

#[derive(Default)]
struct Shared {
    model: Model,
    up: update::State,
    vt_key: String,
    unread: HashMap<String, usize>,
    events: Vec<(u64, Event)>,
    opts: Vec<(u64, Opt)>,
    /// Highest event number taken by the UI.
    ev_seen: u64,
}

struct Inner {
    st: Mutex<Shared>,
    tx: Option<UnboundedSender<Vec<u8>>>,
    seq: AtomicU64,
    repaint: Mutex<Option<Repaint>>,
    data_dir: PathBuf,
    signals: Arc<Signals>,
}

#[derive(Clone)]
pub struct Link(Arc<Inner>);

fn apply_opt(st: &mut Shared, o: &Opt) {
    match o {
        Opt::Settings(s) => st.model.settings = s.clone(),
        Opt::ClearAdd => st.model.add_status = None,
        Opt::VtKey(k) => st.vt_key = k.clone(),
        Opt::Read(pid) => {
            st.unread.remove(pid);
        }
    }
}

fn apply(st: &mut Shared, snap: Snapshot) {
    let mut m = snap.model;
    ipc::apply_live(&mut m, &snap.live);
    st.model = m;
    st.up = snap.update;
    st.vt_key = snap.vt_key;
    st.unread = snap.unread;
    st.opts.retain(|(seq, _)| *seq > snap.ack);
    let opts = std::mem::take(&mut st.opts);
    for (_, o) in &opts {
        apply_opt(st, o);
    }
    st.opts = opts;
}

#[cfg(feature = "testhooks")]
pub fn trace(what: &str) {
    if std::env::var("HUCK_TRACE").as_deref() == Ok("1") {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        eprintln!("[trace] {ms} ui {} {what}", std::process::id());
    }
}

#[cfg(not(feature = "testhooks"))]
pub fn trace(_what: &str) {}

impl Link {
    /// Sample data for `--shot`.
    pub fn offline(model: Model, up: update::State, signals: Arc<Signals>) -> Self {
        Self(Arc::new(Inner {
            st: Mutex::new(Shared {
                model,
                up,
                ..Shared::default()
            }),
            tx: None,
            seq: AtomicU64::new(0),
            repaint: Mutex::new(None),
            data_dir: std::env::temp_dir().join("huck-offline"),
            signals,
        }))
    }

    /// Connect to the service of `data_dir`, say hello and wait for the first
    /// snapshot. `service_pid`: the pipe must belong to this process. A broken
    /// pipe or `Quit` later sets `signals.quit`.
    pub fn connect(data_dir: &Path, service_pid: Option<u32>, signals: Arc<Signals>) -> anyhow::Result<Self> {
        let name = ipc::pipe_name(data_dir);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<anyhow::Result<Link>>();
        std::thread::Builder::new().name("huck-link".into()).spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ready_tx.send(Err(e.into()));
                    return;
                }
            };
            rt.block_on(async move {
                let pipe = match ipc::connect(&name, Duration::from_secs(5)).await {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = ready_tx.send(Err(anyhow::anyhow!("connect {name}: {e}")));
                        return;
                    }
                };
                if let Some(want) = service_pid {
                    if ipc::server_pid(&pipe) != Some(want) {
                        let _ = ready_tx.send(Err(anyhow::anyhow!("pipe does not belong to the service")));
                        return;
                    }
                }
                let mut conn = ipc::spawn_conn::<_, ToUi>(pipe);
                let tx = conn.tx.clone();
                let hello = ToService::Hello {
                    proto: ipc::PROTO,
                    pid: std::process::id(),
                };
                if let Ok(b) = ipc::encode(&hello) {
                    let _ = tx.send(b);
                }
                // Hello, then the first snapshot
                let data_dir = match conn.rx.recv().await {
                    Some(Ok(ToUi::Hello { proto, data_dir, .. })) if proto == ipc::PROTO => data_dir,
                    other => {
                        let _ = ready_tx.send(Err(anyhow::anyhow!("no hello: {:?}", other.map(|r| r.map(|_| ())))));
                        return;
                    }
                };
                let link = Link(Arc::new(Inner {
                    st: Mutex::new(Shared::default()),
                    tx: Some(tx),
                    seq: AtomicU64::new(0),
                    repaint: Mutex::new(None),
                    data_dir,
                    signals,
                }));
                let mut ready = Some(ready_tx);
                while let Some(msg) = conn.rx.recv().await {
                    let Ok(msg) = msg else { break };
                    match msg {
                        ToUi::State(snap) => {
                            apply(&mut link.0.st.lock(), *snap);
                            if let Some(r) = ready.take() {
                                trace("first-state");
                                let _ = r.send(Ok(link.clone()));
                            }
                        }
                        ToUi::Event { seq, ev } => {
                            trace(&format!("event {seq} {ev:?}"));
                            link.0.st.lock().events.push((seq, ev));
                        }
                        ToUi::Quit => break,
                        ToUi::Hello { .. } => {}
                    }
                    link.repaint();
                }
                // pipe closed, garbage or Quit: the UI ends
                if let Some(r) = ready.take() {
                    let _ = r.send(Err(anyhow::anyhow!("service closed the pipe")));
                }
                link.0.signals.quit.store(true, Ordering::SeqCst);
                link.repaint();
            });
        })?;
        ready_rx.recv_timeout(Duration::from_secs(10)).map_err(|_| anyhow::anyhow!("no answer from the service"))?
    }

    fn repaint(&self) {
        let f = self.0.repaint.lock().clone();
        if let Some(f) = f {
            f();
        }
    }

    pub fn set_repaint(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.0.repaint.lock() = Some(Arc::new(f));
    }

    fn send(&self, msg: &ToService) {
        if let (Some(tx), Ok(b)) = (&self.0.tx, ipc::encode(msg)) {
            let _ = tx.send(b);
        }
    }

    fn cmd(&self, cmd: Cmd) -> u64 {
        let seq = self.0.seq.fetch_add(1, Ordering::SeqCst) + 1;
        self.send(&ToService::Cmd { seq, cmd });
        seq
    }

    /// Send and apply locally until the service confirmed it.
    fn cmd_opt(&self, cmd: Cmd, o: Opt) {
        if self.0.tx.is_none() {
            return;
        }
        let seq = self.cmd(cmd);
        let mut st = self.0.st.lock();
        apply_opt(&mut st, &o);
        st.opts.push((seq, o));
    }

    pub fn status(&self, s: UiStatus) {
        self.send(&ToService::Status(s));
    }

    // ------------------------------------------------------------ reads

    pub fn snapshot(&self) -> Model {
        self.0.st.lock().model.clone()
    }

    pub fn update_state(&self) -> update::State {
        self.0.st.lock().up.clone()
    }

    pub fn unread(&self) -> HashMap<String, usize> {
        self.0.st.lock().unread.clone()
    }

    pub fn vt_key(&self) -> String {
        self.0.st.lock().vt_key.clone()
    }

    pub fn data_dir(&self) -> &Path {
        &self.0.data_dir
    }

    pub fn version(&self) -> Version {
        Version::current()
    }

    /// The invitation code (clipboard only, never on screen).
    pub fn my_code(&self) -> String {
        let st = self.0.st.lock();
        huck::code::encode_strs(&st.model.my_id, &st.model.token).unwrap_or_default()
    }

    /// Events since the last call. Marks them seen.
    pub fn take_events(&self) -> Events {
        let mut st = self.0.st.lock();
        let mut out = Events::default();
        for (seq, ev) in std::mem::take(&mut st.events) {
            st.ev_seen = st.ev_seen.max(seq);
            match ev {
                Event::Show => out.show = true,
                Event::Settings => out.settings = true,
                Event::Popup { tray } => out.popups.push(tray),
                Event::Notice(n) => out.notices.push(n),
            }
        }
        out
    }

    pub fn ev_seen(&self) -> u64 {
        self.0.st.lock().ev_seen
    }

    // ------------------------------------------------------------ commands

    pub fn decide(&self, tid: u64, accept: bool) {
        self.cmd(Cmd::Decide { tid, accept });
    }
    pub fn accept_unchecked(&self, tid: u64) {
        self.cmd(Cmd::AcceptUnchecked(tid));
    }
    pub fn skip_scan(&self, tid: u64) {
        self.cmd(Cmd::SkipScan(tid));
    }
    pub fn cancel(&self, tid: u64) {
        self.cmd(Cmd::Cancel(tid));
    }
    pub fn delete_kept(&self, tid: u64) {
        self.cmd(Cmd::DeleteKept(tid));
    }
    pub fn release_kept(&self, tid: u64) {
        self.cmd(Cmd::ReleaseKept(tid));
    }
    pub fn block(&self, pid: &str) {
        self.cmd(Cmd::Block(pid.into()));
    }
    pub fn unblock(&self, pid: &str) {
        self.cmd(Cmd::Unblock(pid.into()));
    }
    pub fn save_contact(&self, pid: &str) {
        self.cmd(Cmd::SaveContact(pid.into()));
    }
    pub fn remove_contact(&self, pid: &str) {
        self.cmd(Cmd::RemoveContact(pid.into()));
    }
    pub fn accept_request(&self, pid: &str) {
        self.cmd(Cmd::AcceptRequest(pid.into()));
    }
    pub fn decline_request(&self, pid: &str) {
        self.cmd(Cmd::DeclineRequest(pid.into()));
    }
    pub fn add_friend(&self, code: &str) {
        self.cmd(Cmd::AddFriend(code.into()));
    }
    pub fn clear_add_status(&self) {
        self.cmd_opt(Cmd::ClearAddStatus, Opt::ClearAdd);
    }
    pub fn renew_code(&self) {
        self.cmd(Cmd::RenewCode);
    }
    pub fn set_settings(&self, s: Settings) {
        self.cmd_opt(Cmd::SetSettings(s.clone()), Opt::Settings(s));
    }
    pub fn set_vt_key(&self, key: &str) {
        let key: String = key.chars().filter(|c| !c.is_whitespace()).collect();
        self.cmd_opt(Cmd::SetVtKey(key.clone()), Opt::VtKey(key));
    }
    pub fn send_files(&self, pid: &str, paths: Vec<PathBuf>) {
        if !paths.is_empty() {
            self.cmd(Cmd::SendFiles { pid: pid.into(), paths });
        }
    }
    pub fn refresh_presence(&self) {
        self.cmd(Cmd::RefreshPresence);
    }
    pub fn mark_read(&self, pid: &str) {
        if self.0.st.lock().unread.contains_key(pid) {
            self.cmd_opt(Cmd::MarkRead(pid.into()), Opt::Read(pid.into()));
        }
    }
    pub fn update_check(&self) {
        self.cmd(Cmd::UpdateCheck);
    }
    pub fn update_install(&self) {
        self.cmd(Cmd::UpdateInstall);
    }
    pub fn update_set_auto(&self, on: bool) {
        self.cmd(Cmd::UpdateAuto(on));
    }
}
