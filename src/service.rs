//! Background service (default start, `--minimized`, autostart): tray, engine,
//! updater, single instance. No GL, no eframe, no winit: in the tray it holds
//! only the network. Windows and notifications live in the UI process
//! (`--ui`), which the service starts when something has to be shown and tells
//! to end once the window is closed and no notification is left.
//!
//! The UI talks to the service over the named pipe (`huck::ipc`): snapshots and
//! numbered events go out, commands and the UI's status come back. A crashed
//! UI only drops its connection; the next event starts a new one.

use crate::tray;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::runtime::Handle;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::Notify;
use huck::ipc::{self, Cmd, Event, Snapshot, ToService, ToUi, UiStatus};
use huck::model::{Dir, Model, Status};
use huck::update::{self, Phase, Updater};
use huck::{sys, Engine};

/// At most this often a new snapshot (progress bars), unless a notice waits.
const STATE_EVERY: Duration = Duration::from_millis(33);
/// An idle UI process (window closed, no notification) ends after this long.
const LINGER: Duration = Duration::ZERO;
/// A started UI process must connect within this time.
const CONNECT_WAIT: Duration = Duration::from_secs(15);
/// How long `Quit` may take before a UI process we started is killed.
const QUIT_WAIT: Duration = Duration::from_secs(3);
/// A UI process started ahead of a likely tray click (mouse on the icon)
/// stays this long even while it has nothing to show.
const WARM_FOR: Duration = Duration::from_secs(4);

struct UiSlot {
    /// Connection number; 0 while the process is still starting.
    conn: u64,
    pid: Option<u32>,
    /// Set when we started the process (not for a UI started by hand).
    child: Option<Child>,
    tx: Option<UnboundedSender<Vec<u8>>>,
    /// Events for a UI that has not connected yet.
    pending: Vec<Vec<u8>>,
    status: UiStatus,
    /// Last command applied from this connection.
    ack: u64,
    /// Last event number sent to this UI.
    last_ev: u64,
    /// Number of the last `Show` sent: the window counts as open until the UI saw it.
    show_ev: u64,
    idle_since: Option<Instant>,
    spawned: Instant,
    /// Started ahead of a click: kept while idle until then.
    warm_until: Option<Instant>,
    /// Last snapshot sent (an unchanged one is not sent again).
    last_state: Option<Vec<u8>>,
    last_state_at: Option<Instant>,
}

impl UiSlot {
    fn starting(child: Child) -> Self {
        Self {
            conn: 0,
            pid: Some(child.id()),
            child: Some(child),
            tx: None,
            pending: Vec::new(),
            status: UiStatus::default(),
            ack: 0,
            last_ev: 0,
            show_ev: 0,
            idle_since: None,
            spawned: Instant::now(),
            warm_until: None,
            last_state: None,
            last_state_at: None,
        }
    }

    /// Main window open, or about to open (a `Show` it has not taken in yet).
    fn window(&self) -> bool {
        self.status.window || self.show_ev > self.status.ev_seen
    }
}

#[derive(Default)]
struct St {
    ui: Option<UiSlot>,
    next_conn: u64,
    ev_seq: u64,
    /// Finished incoming transfers per contact nobody looked at yet.
    unread: HashMap<String, usize>,
    /// Finished incoming transfers already counted (or there at start).
    seen: HashSet<u64>,
    quitting: bool,
    restarting: bool,
    wake_at: Option<Instant>,
}

impl St {
    fn wake(&mut self, at: Instant) {
        self.wake_at = Some(self.wake_at.map_or(at, |w| w.min(at)));
    }
}

struct Inner {
    eng: Engine,
    upd: Updater,
    kick: Notify,
    st: Mutex<St>,
    main_tid: u32,
    exe: PathBuf,
    /// Tray icon rectangle (physical px), refreshed on every click; the
    /// testhooks popup click uses it like a real one.
    tray_rect: Mutex<Option<[i32; 4]>>,
}

#[derive(Clone)]
pub struct Service(Arc<Inner>);

#[cfg(feature = "testhooks")]
fn trace(what: &str) {
    if std::env::var("HUCK_TRACE").as_deref() == Ok("1") {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        eprintln!("[trace] {ms} service {} {what}", std::process::id());
    }
}

#[cfg(not(feature = "testhooks"))]
fn trace(_what: &str) {}

fn done_in(m: &Model) -> impl Iterator<Item = &huck::model::Transfer> {
    m.history.iter().filter(|t| t.dir == Dir::In && t.status == Status::Done)
}

/// Run the service until "Quit" in the tray or a finished update. `show`:
/// open the main window right away (normal start, not autostart).
pub fn run(eng: Engine, upd: Updater, rt: Handle, show: bool) -> anyhow::Result<()> {
    let listener = {
        let _g = rt.enter();
        ipc::Listener::bind(&ipc::pipe_name(eng.data_dir()))?
    };
    let seen = eng.with(|m| done_in(m).map(|t| t.id).collect());
    let svc = Service(Arc::new(Inner {
        eng: eng.clone(),
        upd: upd.clone(),
        kick: Notify::new(),
        st: Mutex::new(St {
            seen,
            ..St::default()
        }),
        main_tid: unsafe { windows::Win32::System::Threading::GetCurrentThreadId() },
        exe: std::env::current_exe()?,
        tray_rect: Mutex::new(None),
    }));
    let s = svc.clone();
    eng.set_repaint(move || s.0.kick.notify_one());
    let s = svc.clone();
    upd.set_repaint(move || s.0.kick.notify_one());
    rt.spawn(svc.clone().accept_loop(listener));
    rt.spawn(svc.clone().pump());

    let s = svc.clone();
    sys::listen_show(eng.data_dir(), move || s.show());
    // the installer or uninstaller asks us to go
    let s = svc.clone();
    sys::listen_quit(eng.data_dir(), move || s.quit());
    let (s1, s2, s3, s4, s5) = (svc.clone(), svc.clone(), svc.clone(), svc.clone(), svc.clone());
    let tray = tray::create(tray::Handlers {
        popup: Box::new(move |r| s1.popup(r)),
        warm: Box::new(move || s5.warm()),
        show: Box::new(move || s2.show()),
        settings: Box::new(move || s3.settings()),
        quit: Box::new(move || s4.quit()),
    });
    *svc.0.tray_rect.lock() = tray.as_ref().and_then(tray::Tray::rect);
    if show {
        svc.show();
    }
    #[cfg(feature = "testhooks")]
    test_popup_clicks(svc.clone());

    // Win32 message loop for the tray window; WM_QUIT from `quit` ends it, WM_THEME swaps the glyph.
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, TranslateMessage, MSG};
    let mut msg = MSG::default();
    loop {
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if r.0 <= 0 {
            break;
        }
        if msg.hwnd.0.is_null() && msg.message == tray::WM_THEME {
            if let Some(t) = &tray {
                t.refresh();
            }
            continue;
        }
        if msg.hwnd.0.is_null() && msg.message == tray::WM_LANG {
            if let Some(t) = &tray {
                t.relabel();
            }
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    drop(tray);
    Ok(())
}

impl Service {
    fn kick(&self) {
        self.0.kick.notify_one();
    }

    /// Tray click, "Open", second start: main window up (new UI process if needed).
    pub fn show(&self) {
        let mut st = self.0.st.lock();
        if st.quitting {
            return;
        }
        self.send_event(&mut st, Event::Show);
    }

    /// "Settings" in the tray menu: main window with the settings.
    pub fn settings(&self) {
        let mut st = self.0.st.lock();
        if st.quitting {
            return;
        }
        self.send_event(&mut st, Event::Settings);
    }

    /// Left click on the tray icon: the popup above the tray (the UI closes it
    /// when it is open already). Starts a UI process if none runs.
    pub fn popup(&self, tray: Option<[i32; 4]>) {
        if tray.is_some() {
            *self.0.tray_rect.lock() = tray;
        }
        let tray = tray.or(*self.0.tray_rect.lock());
        let mut st = self.0.st.lock();
        if st.quitting {
            return;
        }
        self.send_event(&mut st, Event::Popup { tray });
    }

    /// The mouse is on the tray icon: start the UI process ahead of the click
    /// (the GL start is most of a cold popup), or keep a running one a bit longer.
    pub fn warm(&self) {
        let mut st = self.0.st.lock();
        if st.quitting {
            return;
        }
        let until = Instant::now() + WARM_FOR;
        if let Some(slot) = st.ui.as_mut() {
            slot.warm_until = Some(until);
            return;
        }
        trace("warm-ui");
        if let Some(child) = self.spawn_ui() {
            let mut slot = UiSlot::starting(child);
            slot.warm_until = Some(until);
            st.ui = Some(slot);
        }
    }

    /// "Quit" in the tray: end the UI, then the message loop (main thread shuts the engine down).
    pub fn quit(&self) {
        let slot = {
            let mut st = self.0.st.lock();
            if st.quitting {
                return;
            }
            st.quitting = true;
            st.ui.take()
        };
        let me = self.clone();
        std::thread::spawn(move || {
            if let Some(s) = slot {
                end_ui(s);
            }
            me.end_loop();
        });
    }

    fn end_loop(&self) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
        unsafe {
            let _ = PostThreadMessageW(self.0.main_tid, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }

    fn spawn_ui(&self) -> Option<Child> {
        trace("spawn-ui");
        Command::new(&self.0.exe)
            .arg("--ui")
            .arg(format!("--service={}", std::process::id()))
            .spawn()
            .map_err(|e| eprintln!("[huck] start UI: {e}"))
            .ok()
    }

    /// Numbered event to the UI; starts a UI process if none is there.
    fn send_event(&self, st: &mut St, ev: Event) {
        st.ev_seq += 1;
        let seq = st.ev_seq;
        trace(&format!("event {seq} {ev:?}"));
        // the main window counts as open once it saw this event
        let show = matches!(ev, Event::Show | Event::Settings);
        // the user clicked: the UI may take the foreground
        let fg = show || matches!(ev, Event::Popup { .. });
        let Ok(b) = ipc::encode(&ToUi::Event { seq, ev }) else { return };
        if let Some(slot) = st.ui.as_mut() {
            slot.last_ev = seq;
            slot.idle_since = None;
            if show {
                slot.show_ev = seq;
            }
            if fg {
                sys::allow_foreground(slot.pid);
            }
            match &slot.tx {
                None => {
                    slot.pending.push(b);
                    return;
                }
                Some(tx) if tx.send(b.clone()).is_ok() => return,
                Some(_) => st.ui = None, // pipe gone: start a fresh UI below
            }
        }
        if let Some(child) = self.spawn_ui() {
            if fg {
                sys::allow_foreground(Some(child.id()));
            }
            let mut slot = UiSlot::starting(child);
            slot.pending.push(b);
            slot.last_ev = seq;
            if show {
                slot.show_ev = seq;
            }
            st.ui = Some(slot);
        }
    }

    /// Encoded snapshot for the UI.
    fn state_frame(&self, model: Model, up: update::State, unread: HashMap<String, usize>, ack: u64) -> Option<Vec<u8>> {
        let live = ipc::live_of(&model);
        let snap = Snapshot {
            model,
            live,
            update: up,
            vt_key: self.0.eng.vt_key(),
            unread,
            ack,
        };
        ipc::encode(&ToUi::State(Box::new(snap))).ok()
    }

    async fn pump(self) {
        loop {
            let wait = self
                .0
                .st
                .lock()
                .wake_at
                .map(|t| t.saturating_duration_since(Instant::now()))
                .unwrap_or(Duration::from_secs(1));
            tokio::select! {
                _ = self.0.kick.notified() => {}
                _ = tokio::time::sleep(wait) => {}
            }
            self.tick();
        }
    }

    /// Notices, unread counts, snapshot, idle UI, finished update.
    fn tick(&self) {
        let notices = self.0.eng.take_notices();
        let model = self.0.eng.snapshot();
        let up = self.0.upd.state();
        let now = Instant::now();
        let mut st = self.0.st.lock();
        if st.quitting {
            return;
        }
        st.wake_at = None;

        // unread: finished incoming transfers the user was not looking at
        let looking = st.ui.as_ref().and_then(|s| s.status.looking.clone());
        for t in done_in(&model) {
            if st.seen.insert(t.id) && looking.as_deref() != Some(t.peer.as_str()) {
                *st.unread.entry(t.peer.clone()).or_default() += 1;
            }
        }
        if let Some(p) = &looking {
            st.unread.remove(p);
        }

        // a started UI that never connected
        if let Some(slot) = st.ui.as_mut().filter(|s| s.tx.is_none()) {
            let exited = slot.child.as_mut().is_some_and(|c| !matches!(c.try_wait(), Ok(None)));
            if exited || slot.spawned.elapsed() > CONNECT_WAIT {
                if let Some(c) = slot.child.as_mut() {
                    let _ = c.kill();
                }
                eprintln!("[huck] UI process did not connect");
                st.ui = None;
            } else {
                st.wake(now + Duration::from_millis(500));
            }
        }

        // snapshot first, then the notices that refer to it
        let unread = st.unread.clone();
        let mut wake = None;
        if let Some(slot) = st.ui.as_mut().filter(|s| s.tx.is_some()) {
            let due = slot.last_state_at.is_none_or(|t| now.duration_since(t) >= STATE_EVERY);
            if due || !notices.is_empty() {
                if let Some(b) = self.state_frame(model, up.clone(), unread, slot.ack) {
                    if slot.last_state.as_ref() != Some(&b) {
                        if let Some(tx) = &slot.tx {
                            let _ = tx.send(b.clone());
                        }
                        slot.last_state = Some(b);
                        slot.last_state_at = Some(now);
                    }
                }
            } else if let Some(t) = slot.last_state_at {
                wake = Some(t + STATE_EVERY);
            }
        }
        if let Some(w) = wake {
            st.wake(w);
        }
        for n in notices {
            self.send_event(&mut st, Event::Notice(n));
        }

        // idle UI (window closed, nothing on screen, every event seen): end it
        let mut end = None;
        if let Some(slot) = st.ui.as_mut().filter(|s| s.tx.is_some()) {
            let warm = slot.warm_until.filter(|t| *t > now);
            if slot.status.idle && slot.status.ev_seen >= slot.last_ev {
                let since = *slot.idle_since.get_or_insert(now);
                if let Some(w) = warm {
                    st.wake(w);
                } else if now.duration_since(since) >= LINGER {
                    end = st.ui.take();
                } else {
                    st.wake(since + LINGER);
                }
            } else {
                slot.idle_since = None;
            }
        }
        if let Some(slot) = end {
            trace("ui-idle-quit");
            if let Some(tx) = &slot.tx {
                if let Ok(b) = ipc::encode(&ToUi::Quit) {
                    let _ = tx.send(b);
                }
            }
            // the process ends on its own; dropping `child` does not kill it
        }

        // update swapped in: end the UI, start the new exe, quit
        if up.phase == Phase::Restart && !st.restarting {
            st.restarting = true;
            st.quitting = true;
            let window = st.ui.as_ref().is_some_and(UiSlot::window);
            trace(&format!("update-restart window={window}"));
            let slot = st.ui.take();
            let me = self.clone();
            std::thread::spawn(move || me.restart_for_update(slot, window));
        }
        drop(st);

        #[cfg(feature = "testhooks")]
        if up.phase == Phase::Available && std::env::var("HUCK_TEST_AUTO_UPDATE").as_deref() == Ok("1") {
            // unattended updater test: install as soon as a newer version shows up
            self.0.upd.install();
        }
    }

    fn restart_for_update(&self, slot: Option<UiSlot>, window: bool) {
        if let Some(s) = slot {
            end_ui(s);
        }
        // the new process waits for our PID, then takes the instance lock
        match self.0.upd.relaunch(!window) {
            Ok(()) => self.end_loop(),
            Err(_) => {
                self.0.upd.restart_failed();
                let mut st = self.0.st.lock();
                st.quitting = false;
                st.restarting = false;
            }
        }
    }

    async fn accept_loop(self, mut l: ipc::Listener) {
        loop {
            match l.accept().await {
                Ok(pipe) => {
                    let s = self.clone();
                    tokio::spawn(s.serve(pipe));
                }
                Err(e) => {
                    eprintln!("[huck] pipe: {e}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }

    /// One UI connection: hello, snapshot plus waiting events, then commands
    /// and status until the pipe closes. Anything but a valid hello first, or
    /// a message that does not parse, ends the connection (never the service).
    async fn serve(self, pipe: NamedPipeServer) {
        let pid = ipc::client_pid(&pipe);
        let mut conn = ipc::spawn_conn::<_, ToService>(pipe);
        match tokio::time::timeout(Duration::from_secs(5), conn.rx.recv()).await {
            Ok(Some(Ok(ToService::Hello { proto, .. }))) if proto == ipc::PROTO => {}
            other => {
                eprintln!("[huck] pipe client {pid:?} rejected: {}", describe(&other));
                return;
            }
        }
        let hello = ToUi::Hello {
            proto: ipc::PROTO,
            pid: std::process::id(),
            data_dir: self.0.eng.data_dir().to_path_buf(),
        };
        if let Ok(b) = ipc::encode(&hello) {
            let _ = conn.tx.send(b);
        }
        // attach: adopt the process we started (with its waiting events) or replace the old UI
        let model = self.0.eng.snapshot();
        let up = self.0.upd.state();
        let id = {
            let mut st = self.0.st.lock();
            if st.quitting {
                return;
            }
            st.next_conn += 1;
            let id = st.next_conn;
            let mut slot = match st.ui.take() {
                Some(s) if s.tx.is_none() => s,
                old => {
                    if let Some(tx) = old.and_then(|o| o.tx) {
                        if let Ok(b) = ipc::encode(&ToUi::Quit) {
                            let _ = tx.send(b);
                        }
                    }
                    UiSlot {
                        conn: 0,
                        pid,
                        child: None,
                        tx: None,
                        pending: Vec::new(),
                        status: UiStatus::default(),
                        ack: 0,
                        last_ev: 0,
                        show_ev: 0,
                        idle_since: None,
                        spawned: Instant::now(),
                        warm_until: None,
                        last_state: None,
                        last_state_at: None,
                    }
                }
            };
            slot.conn = id;
            slot.pid = pid.or(slot.pid);
            if let Some(b) = self.state_frame(model, up, st.unread.clone(), 0) {
                let _ = conn.tx.send(b.clone());
                slot.last_state = Some(b);
                slot.last_state_at = Some(Instant::now());
            }
            for b in slot.pending.drain(..) {
                let _ = conn.tx.send(b);
            }
            slot.tx = Some(conn.tx.clone());
            st.ui = Some(slot);
            trace(&format!("ui-connected {pid:?}"));
            id
        };

        while let Some(msg) = conn.rx.recv().await {
            match msg {
                Ok(ToService::Cmd { seq, cmd }) => {
                    self.apply(cmd);
                    if let Some(s) = self.0.st.lock().ui.as_mut().filter(|s| s.conn == id) {
                        s.ack = seq;
                    }
                }
                Ok(ToService::Status(status)) => {
                    if let Some(s) = self.0.st.lock().ui.as_mut().filter(|s| s.conn == id) {
                        s.status = status;
                    }
                }
                Ok(ToService::Hello { .. }) => {}
                Err(e) => {
                    if !matches!(e, ipc::RecvErr::Closed) {
                        eprintln!("[huck] pipe client {pid:?}: {e}");
                    }
                    break;
                }
            }
            self.kick();
        }
        let mut st = self.0.st.lock();
        if st.ui.as_ref().is_some_and(|s| s.conn == id) {
            st.ui = None;
        }
        drop(st);
        self.kick();
    }

    fn apply(&self, cmd: Cmd) {
        let eng = &self.0.eng;
        match cmd {
            Cmd::Decide { tid, accept } => eng.decide(tid, accept),
            Cmd::AcceptUnchecked(tid) => eng.accept_unchecked(tid),
            Cmd::SkipScan(tid) => eng.skip_scan(tid),
            Cmd::Cancel(tid) => eng.cancel(tid),
            Cmd::DeleteKept(tid) => eng.delete_kept(tid),
            Cmd::ReleaseKept(tid) => eng.release_kept(tid),
            Cmd::Block(pid) => eng.block(&pid),
            Cmd::Unblock(pid) => eng.unblock(&pid),
            Cmd::SaveContact(pid) => eng.save_contact(&pid),
            Cmd::RemoveContact(pid) => eng.remove_contact(&pid),
            Cmd::AcceptRequest(pid) => eng.accept_request(&pid),
            Cmd::DeclineRequest(pid) => eng.decline_request(&pid),
            Cmd::AddFriend(code) => eng.add_friend(&code),
            Cmd::ClearAddStatus => eng.clear_add_status(),
            Cmd::RenewCode => eng.renew_code(),
            Cmd::SetSettings(s) => {
                let autostart = s.autostart;
                let changed = eng.with(|m| m.settings.autostart != autostart);
                let lang_changed = eng.with(|m| m.settings.language != s.language);
                eng.set_settings(s);
                if changed {
                    let _ = sys::set_autostart(autostart);
                }
                if lang_changed {
                    // tray menu texts follow (posted: the menu lives on the main thread)
                    use windows::Win32::Foundation::{LPARAM, WPARAM};
                    unsafe {
                        let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(self.0.main_tid, tray::WM_LANG, WPARAM(0), LPARAM(0));
                    }
                }
            }
            Cmd::SetVtKey(k) => eng.set_vt_key(&k),
            Cmd::SendFiles { pid, paths } => eng.send_files(&pid, paths),
            Cmd::RefreshPresence => eng.refresh_presence(),
            Cmd::MarkRead(pid) => {
                self.0.st.lock().unread.remove(&pid);
            }
            Cmd::UpdateCheck => self.0.upd.check_now(),
            Cmd::UpdateInstall => self.0.upd.install(),
            Cmd::UpdateAuto(on) => self.0.upd.set_auto(on),
        }
    }
}

/// `HUCK_TEST_POPUP=<ms>[,<ms>…]`: tray clicks without the mouse, through the
/// same call as a real left click ([`Service::popup`] with the icon's
/// rectangle), at these times after the start, or after the first friend is
/// saved with `HUCK_TEST_POPUP_WHEN=friend`. A second click closes the popup.
/// `HUCK_TEST_POPUP_HOVER=<ms>`: the mouse "enters" the icon this long before
/// each click ([`Service::warm`], as the real `Enter` event does).
#[cfg(feature = "testhooks")]
fn test_popup_clicks(svc: Service) {
    let Ok(list) = std::env::var("HUCK_TEST_POPUP") else { return };
    let times: Vec<u64> = list.split(',').filter_map(|v| v.trim().parse().ok()).collect();
    let want_friend = std::env::var("HUCK_TEST_POPUP_WHEN").as_deref() == Ok("friend");
    let hover = std::env::var("HUCK_TEST_POPUP_HOVER").ok().and_then(|v| v.parse::<u64>().ok());
    std::thread::spawn(move || {
        if want_friend {
            let t0 = Instant::now();
            while !svc.0.eng.with(|m| m.contacts.iter().any(|c| c.kind == huck::model::ContactKind::Friend)) {
                if t0.elapsed() > Duration::from_secs(180) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        let base = Instant::now();
        for ms in times {
            let at = base + Duration::from_millis(ms);
            if let Some(h) = hover {
                std::thread::sleep(at.checked_sub(Duration::from_millis(h)).unwrap_or(base).saturating_duration_since(Instant::now()));
                trace("test-popup-hover");
                svc.warm();
            }
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
            trace("test-popup-click");
            svc.popup(None);
        }
    });
}

fn describe(r: &Result<Option<Result<ToService, ipc::RecvErr>>, tokio::time::error::Elapsed>) -> String {
    match r {
        Err(_) => "no hello".into(),
        Ok(None) => "closed".into(),
        Ok(Some(Err(e))) => e.to_string(),
        Ok(Some(Ok(ToService::Hello { proto, .. }))) => format!("protocol {proto}"),
        Ok(Some(Ok(_))) => "no hello first".into(),
    }
}

/// Tell a UI process to end and wait for it (blocking); kill it if we started
/// it and it does not go.
fn end_ui(mut s: UiSlot) {
    if let Some(tx) = &s.tx {
        if let Ok(b) = ipc::encode(&ToUi::Quit) {
            let _ = tx.send(b);
        }
    }
    let gone = match (s.tx.is_some(), s.pid) {
        (true, Some(pid)) => sys::wait_process_exit(pid, QUIT_WAIT),
        _ => false,
    };
    if !gone {
        if let Some(c) = s.child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
