//! Tray popup: a left click on the tray icon opens a small window right above
//! the tray (like Mullvad or the Windows 11 flyouts), so sending does not need
//! the whole app. Two ways: pick a friend, then drop (or "Choose") and it goes
//! out at once; or drop first (staged, "2 files ready · 1.4 GB"), then click a
//! friend. After sending it shows "Sent to Finn" for about a second and slides
//! away; the transfer goes on in a notification.
//!
//! One frameless, topmost window without a taskbar button (`win::make_frameless`
//! plus `win::make_popup`). Unlike a notification it takes the focus. It sits
//! on the monitor whose taskbar holds the clicked icon, a gap away from the
//! taskbar and the screen edge, and reaches down to the taskbar: the card
//! slides in from there (`SLIDE_IN`) and out again. It closes on Escape, on a
//! second tray click and on a click elsewhere: losing the focus closes it once
//! the mouse button is up again, so pressing on a file in Explorer and dragging
//! it here keeps it open (see [`Blur`]).

use super::app::HuckApp;
use super::logo::{self, Art};
use super::stage::{self, Stage};
use super::theme::{alpha, font, th, W};
use super::w::{self, Btn};
use super::{icons, link::trace, win};
use egui::{Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use huck::brand;
use huck::i18n::{fill, t};
use huck::model::{Contact, ContactKind, Dir, Model, Status, Transfer};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

pub const SLIDE_IN: Duration = Duration::from_millis(180);
pub const SLIDE_OUT: Duration = Duration::from_millis(140);
/// "Sent to Finn" stays this long, then the popup slides away.
pub const SENT_FOR: Duration = Duration::from_millis(1000);
/// A tray click this soon after the popup closed because of that very click
/// (focus went to the taskbar) does not open it again.
pub const REOPEN_GUARD: Duration = Duration::from_millis(500);
/// Running transfers listed at the bottom.
const MAX_TRANSFERS: usize = 2;
const PAD: f32 = 14.0;
const ROW: f32 = 44.0;
const DROP_H: f32 = 92.0;

// ===================================================================== placement

/// Taskbar side of the monitor: the popup slides in from there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Bottom,
    Top,
    Left,
    Right,
}

/// Window rectangle (physical px: left, top, right, bottom). It includes the
/// gap towards the taskbar, so the card emerges right at the taskbar edge.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Place {
    pub rect: [i32; 4],
    pub side: Side,
    pub scale: f32,
}

fn clamp_i(v: i32, lo: i32, hi: i32) -> i32 {
    if hi < lo {
        lo
    } else {
        v.clamp(lo, hi)
    }
}

/// Where the popup goes on the monitor with work area `work` and bounds
/// `mon` at `scale`: centered on the tray icon `tray` along the taskbar
/// (else in the corner), never closer than the gap to the screen edge.
pub fn place(work: [i32; 4], mon: [i32; 4], scale: f32, tray: Option<[i32; 4]>, size: Vec2, edge: f32) -> Place {
    let side = if work[3] < mon[3] {
        Side::Bottom
    } else if work[1] > mon[1] {
        Side::Top
    } else if work[0] > mon[0] {
        Side::Left
    } else if work[2] < mon[2] {
        Side::Right
    } else {
        // hidden taskbar: guess from the icon, else bottom
        match tray {
            Some(r) if (r[1] + r[3]) / 2 < (mon[1] + mon[3]) / 2 => Side::Top,
            _ => Side::Bottom,
        }
    };
    let e = (edge * scale).round() as i32;
    let cw = (size.x * scale).round() as i32;
    let ch = (size.y * scale).round() as i32;
    let rect = match side {
        Side::Bottom | Side::Top => {
            let x = match tray {
                Some(r) => (r[0] + r[2]) / 2 - cw / 2,
                None => work[2] - e - cw,
            };
            let x = clamp_i(x, work[0] + e, work[2] - e - cw);
            if side == Side::Bottom {
                [x, work[3] - ch - e, x + cw, work[3]]
            } else {
                [x, work[1], x + cw, work[1] + ch + e]
            }
        }
        Side::Left | Side::Right => {
            let y = match tray {
                Some(r) => (r[1] + r[3]) / 2 - ch / 2,
                None => work[3] - e - ch,
            };
            let y = clamp_i(y, work[1] + e, work[3] - e - ch);
            if side == Side::Right {
                [work[2] - cw - e, y, work[2], y + ch]
            } else {
                [work[0], y, work[0] + cw + e, y + ch]
            }
        }
    };
    Place { rect, side, scale }
}

/// The card inside the window (logical): everything but the gap strip.
pub fn card_rect(full: Rect, side: Side, edge: f32) -> Rect {
    match side {
        Side::Bottom => Rect::from_min_max(full.min, Pos2::new(full.right(), full.bottom() - edge)),
        Side::Top => Rect::from_min_max(Pos2::new(full.left(), full.top() + edge), full.max),
        Side::Left => Rect::from_min_max(Pos2::new(full.left() + edge, full.top()), full.max),
        Side::Right => Rect::from_min_max(full.min, Pos2::new(full.right() - edge, full.bottom())),
    }
}

/// Offset of the card while sliding: `out` 0 = resting, 1 = fully behind the taskbar edge.
pub fn slide(side: Side, out: f32, card: Rect, edge: f32) -> Vec2 {
    match side {
        Side::Bottom => Vec2::new(0.0, out * (card.height() + edge)),
        Side::Top => Vec2::new(0.0, -out * (card.height() + edge)),
        Side::Left => Vec2::new(-out * (card.width() + edge), 0.0),
        Side::Right => Vec2::new(out * (card.width() + edge), 0.0),
    }
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn ease_in(t: f32) -> f32 {
    t.clamp(0.0, 1.0).powi(3)
}

// ===================================================================== logic

/// Why the popup went away.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    /// Clicked elsewhere (or Alt+Tab).
    Blur,
    Escape,
    /// Second tray click.
    Click,
    /// "Sent to …" was shown.
    Sent,
    /// Went on in the main window ("Open Huck", settings, paste code, a transfer).
    App,
}

/// What a tray click does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Click {
    Open,
    Close,
    /// The click that just closed the popup (pressing the tray icon took the
    /// focus away first): do not open it again.
    Ignore,
}

/// Tray clicks: open, close, or nothing (see [`Click::Ignore`]).
#[derive(Default)]
pub struct Gate {
    blurred_at: Option<Instant>,
}

impl Gate {
    pub fn click(&mut self, open: bool, now: Instant) -> Click {
        if open {
            return Click::Close;
        }
        if self.blurred_at.take().is_some_and(|t| now.duration_since(t) < REOPEN_GUARD) {
            return Click::Ignore;
        }
        Click::Open
    }

    pub fn closed(&mut self, why: Why, now: Instant) {
        self.blurred_at = (why == Why::Blur).then_some(now);
    }
}

/// Closing on a click elsewhere. Armed once the popup had the focus; losing
/// it closes the popup when no mouse button is down (the click is over). A
/// drag over the popup or an open file dialog disarms it: after a drop the
/// popup stays until the user picks a friend in it (which focuses it again).
#[derive(Default)]
pub struct Blur {
    armed: bool,
}

impl Blur {
    /// True when the popup should close now.
    pub fn step(&mut self, focused: bool, mouse_down: bool, drag_over: bool, dialog: bool) -> bool {
        if focused {
            self.armed = true;
            return false;
        }
        if drag_over || dialog {
            self.armed = false;
            return false;
        }
        self.armed && !mouse_down
    }
}

/// What was just sent (shown for [`SENT_FOR`]).
#[derive(Clone, Debug)]
pub struct Sent {
    pub name: String,
    pub what: String,
    pub at: Instant,
}

/// Files to send now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Send {
    pub pid: String,
    pub paths: Vec<PathBuf>,
}

/// Picking and dropping: friend first (drop sends at once) or files first
/// (staged until a friend is clicked).
#[derive(Default)]
pub struct Flow {
    pub sel: Option<String>,
    pub stage: Stage,
    pub sent: Option<Sent>,
}

/// "clip.mp4" or "Fotos and 2 more".
fn what_line(paths: &[PathBuf]) -> String {
    let name = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string());
    match paths {
        [] => String::new(),
        [one] => name(one),
        [first, rest @ ..] => format!("{} {}", name(first), fill(t().and_more, &[("n", &rest.len().to_string())])),
    }
}

impl Flow {
    fn send(&mut self, m: &Model, pid: &str, paths: Vec<PathBuf>) -> Option<Send> {
        if paths.is_empty() {
            return None;
        }
        self.sent = Some(Sent {
            name: m.name_of(pid),
            what: what_line(&paths),
            at: Instant::now(),
        });
        Some(Send { pid: pid.to_string(), paths })
    }

    /// Click on a friend: sends what is staged, else selects (or unselects) them.
    pub fn pick(&mut self, m: &Model, pid: &str) -> Option<Send> {
        if self.sent.is_some() || !m.contact(pid).is_some_and(stage::can_send) {
            return None;
        }
        if !self.stage.is_empty() {
            let paths = self.stage.take();
            return self.send(m, pid, paths);
        }
        self.sel = if self.sel.as_deref() == Some(pid) { None } else { Some(pid.to_string()) };
        None
    }

    /// Files dropped or chosen: straight to the selected friend if nothing
    /// waits, else staged.
    pub fn files(&mut self, ctx: &egui::Context, m: &Model, paths: Vec<PathBuf>) -> Option<Send> {
        if self.sent.is_some() || paths.is_empty() {
            return None;
        }
        let target = self.sel.clone().filter(|p| m.contact(p).is_some_and(stage::can_send));
        match target {
            Some(pid) if self.stage.is_empty() => self.send(m, &pid, paths),
            _ => {
                self.stage.add(ctx, paths);
                None
            }
        }
    }
}

// ===================================================================== state

/// Clicks inside the popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    Pick(String),
    ClearStage,
    Choose,
    OpenApp,
    Settings,
    CopyCode,
    PasteCode,
    /// A transfer row: the main window with that contact.
    OpenContact(String),
}

pub struct Popup {
    pub flow: Flow,
    tray: Option<[i32; 4]>,
    place: Option<Place>,
    hwnd: Option<win::HWND>,
    /// Slide-in progress 0..1 (starts once the window sits in place).
    shown: f32,
    /// Sliding out 0..1, and why.
    leaving: Option<(f32, Why)>,
    blur: Blur,
    region: Option<[i32; 4]>,
    last_frame: Option<Instant>,
    opened: Instant,
    visible_traced: bool,
    pick_rx: Option<Receiver<Vec<PathBuf>>>,
    /// Screenshot mode: paint files as dragged over / this friend as hovered.
    pub shot_drag: bool,
    pub shot_hover: Option<String>,
    #[cfg(feature = "testhooks")]
    test: Option<TestPick>,
}

impl Popup {
    pub fn new(tray: Option<[i32; 4]>) -> Self {
        Self {
            flow: Flow::default(),
            tray,
            place: None,
            hwnd: None,
            shown: 0.0,
            leaving: None,
            blur: Blur::default(),
            region: None,
            last_frame: None,
            opened: Instant::now(),
            visible_traced: false,
            pick_rx: None,
            shot_drag: false,
            shot_hover: None,
            #[cfg(feature = "testhooks")]
            test: TestPick::from_env(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.leaving.is_none()
    }

    /// Test drop (testhooks): the window, once it rests in place and, with
    /// `HUCK_TEST_POPUP_PICK=before`, a friend is picked.
    #[cfg(feature = "testhooks")]
    pub fn test_target(&self) -> (Option<win::HWND>, bool) {
        let picked = self.test.as_ref().is_none_or(|t| !t.before || self.flow.sel.is_some());
        (self.hwnd, self.is_open() && self.shown >= 1.0 && picked)
    }

    /// The main window takes over (tray menu "Open Huck" or "Settings").
    pub fn close_for_app(&mut self) {
        self.leave(Why::App);
    }

    fn leave(&mut self, why: Why) {
        if self.leaving.is_none() {
            trace(&format!("popup-close {why:?}"));
            self.leaving = Some((0.0, why));
        }
    }
}

/// `HUCK_TEST_POPUP_PICK=before|after` (testhooks): pick the first friend
/// before the test drop (it sends at once) or after it (staged, then sent).
#[cfg(feature = "testhooks")]
struct TestPick {
    before: bool,
    done: bool,
}

#[cfg(feature = "testhooks")]
impl TestPick {
    fn from_env() -> Option<Self> {
        match std::env::var("HUCK_TEST_POPUP_PICK").ok().as_deref() {
            Some("before") => Some(Self { before: true, done: false }),
            Some("after") => Some(Self { before: false, done: false }),
            _ => None,
        }
    }
}

/// An outgoing transfer started in the popup: once the popup is gone, its
/// notification takes over.
pub struct PendingOut {
    pub pid: String,
    /// Highest transfer id before sending; the new one is above.
    pub after: u64,
    pub since: Instant,
}

// ===================================================================== app glue

impl HuckApp {
    /// A tray click from the service.
    pub fn popup_click(&mut self, ctx: &egui::Context, tray: Option<[i32; 4]>) {
        if !self.m.settings.onboarded {
            // the first start belongs to the main window
            self.show_window(ctx);
            return;
        }
        let open = self.popup.as_ref().is_some_and(Popup::is_open);
        match self.popup_gate.click(open, Instant::now()) {
            Click::Open => {
                trace("popup-open");
                self.popup = Some(Popup::new(tray));
                self.eng.refresh_presence();
                ctx.request_repaint();
            }
            Click::Close => {
                if let Some(p) = self.popup.as_mut() {
                    p.leave(Why::Click);
                }
                ctx.request_repaint();
            }
            Click::Ignore => trace("popup-click-ignored"),
        }
    }

    fn popup_send(&mut self, s: Send) {
        trace(&format!("popup send {} path(s)", s.paths.len()));
        let after = self.m.history.iter().map(|t| t.id).max().unwrap_or(0);
        self.pending_out = Some(PendingOut {
            pid: s.pid.clone(),
            after,
            since: Instant::now(),
        });
        self.eng.send_files(&s.pid, s.paths);
    }

    /// The transfer the popup started, as a notification once the popup is gone.
    pub fn out_notes(&mut self) {
        if self.popup.is_some() {
            return;
        }
        let Some(po) = &self.pending_out else { return };
        let found = self.m.history.iter().filter(|t| t.dir == Dir::Out && t.peer == po.pid && t.id > po.after).map(|t| t.id).max();
        if let Some(id) = found {
            trace(&format!("popup out-note {id}"));
            self.notifier.push(super::notify::NKind::Out(id));
            self.pending_out = None;
        } else if po.since.elapsed() > Duration::from_secs(15) {
            self.pending_out = None;
        }
    }

    /// Run the popup window (every pass while it exists).
    pub fn popup_frame(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.popup.take() else { return };
        let th = th();
        let now = Instant::now();
        let dt = p.last_frame.map_or(0.0, |t| (now - t).as_secs_f32()).min(1.0 / 30.0);
        p.last_frame = Some(now);
        if let Some((l, _)) = p.leaving.as_mut() {
            *l += dt / SLIDE_OUT.as_secs_f32();
        } else if p.hwnd.is_some() {
            p.shown = (p.shown + dt / SLIDE_IN.as_secs_f32()).min(1.0);
        }
        if let Some((l, why)) = p.leaving {
            if l >= 1.0 {
                trace(&format!("popup-gone {why:?}"));
                self.popup_gate.closed(why, now);
                ctx.request_repaint();
                return;
            }
        }
        if p.flow.sent.as_ref().is_some_and(|s| now.duration_since(s.at) >= SENT_FOR) {
            p.leave(Why::Sent);
        }
        // a file dialog from "Choose" came back
        let mut chosen = None;
        if let Some(rx) = &p.pick_rx {
            if let Ok(files) = rx.try_recv() {
                p.pick_rx = None;
                chosen = Some(files);
                if let Some(h) = p.hwnd {
                    win::activate(h);
                }
            }
        }

        let size = Vec2::new(th.popup_w, th.popup_h);
        let pl = *p.place.get_or_insert_with(|| {
            let at = p.tray.map(|r| ((r[0] + r[2]) / 2, (r[1] + r[3]) / 2));
            let (work, mon, scale) = win::monitor_at(at);
            let pl = place(work, mon, scale, p.tray, size, th.popup_edge);
            trace(&format!("popup-place work {work:?} monitor {mon:?} scale {scale} tray {:?} -> {:?} {:?}", p.tray, pl.rect, pl.side));
            pl
        });
        let s = pl.scale;
        let win_size = Vec2::new((pl.rect[2] - pl.rect[0]) as f32 / s, (pl.rect[3] - pl.rect[1]) as f32 / s);
        let title = format!("{} popup {}", brand::APP_NAME, std::process::id());
        let vid = egui::ViewportId::from_hash_of("huck-popup");
        let out = match p.leaving {
            Some((l, _)) => ease_in(l),
            None => 1.0 - ease_out(p.shown),
        };
        let mut acts = Vec::new();
        let (mut focused, mut esc, mut hovering) = (false, false, false);
        let mut dropped: Vec<PathBuf> = Vec::new();
        let mut card_px = None;
        let builder = egui::ViewportBuilder::default()
            .with_title(title.clone())
            .with_inner_size(win_size)
            .with_position(Pos2::new(pl.rect[0] as f32 / s, pl.rect[1] as f32 / s))
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_drag_and_drop(true)
            .with_icon(super::app_icon());
        let t_vp = Instant::now();
        let mut t_ui = Duration::ZERO;
        ctx.show_viewport_immediate(vid, builder, |ui, _| {
            let t_in = Instant::now();
            let full = ui.max_rect();
            let card = card_rect(full, pl.side, th.popup_edge);
            let r = card.translate(slide(pl.side, out, card, th.popup_edge));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt("popup"));
            child.set_clip_rect(full);
            hovering = ui.input(|i| !i.raw.hovered_files.is_empty());
            acts = self.popup_ui(&mut child, r, &mut p, hovering);
            focused = ui.input(|i| i.viewport().focused).unwrap_or(false);
            esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
            dropped = ui.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
            let ppp = ui.ctx().pixels_per_point();
            let rel = card.translate(-full.min.to_vec2());
            card_px = Some([
                (rel.left() * ppp).floor() as i32,
                (rel.top() * ppp).floor() as i32,
                (rel.right() * ppp).ceil() as i32,
                (rel.bottom() * ppp).ceil() as i32,
            ]);
            t_ui = t_in.elapsed();
        });
        if p.hwnd.is_none() {
            trace(&format!("popup-frame viewport {} ms, card {} ms", t_vp.elapsed().as_millis(), t_ui.as_millis()));
        }

        // the window: find it, strip the frame, put it in place, focus it
        match p.hwnd {
            None => {
                if let Some(h) = win::find_own_window(&title) {
                    win::make_frameless(h);
                    win::make_popup(h);
                    win::set_topmost_rect(h, pl.rect);
                    // HUCK_TEST_POPUP_NOFOCUS=1 (testhooks): unattended runs never take the focus
                    #[cfg(feature = "testhooks")]
                    let nofocus = std::env::var("HUCK_TEST_POPUP_NOFOCUS").as_deref() == Ok("1");
                    #[cfg(not(feature = "testhooks"))]
                    let nofocus = false;
                    let fg = !nofocus && win::activate(h);
                    if !nofocus {
                        ctx.send_viewport_cmd_to(vid, egui::ViewportCommand::Focus);
                    }
                    p.hwnd = Some(h);
                    trace(&format!("popup-placed {:?} foreground {fg} after {} ms", pl.rect, p.opened.elapsed().as_millis()));
                }
            }
            Some(h) => {
                if win::make_frameless(h) {
                    trace("popup frame styles restored by winit, stripped again");
                }
                if win::window_rect(h) != Some(pl.rect) {
                    win::set_topmost_rect(h, pl.rect);
                }
                if !p.visible_traced && p.shown > 0.0 {
                    p.visible_traced = true;
                    trace(&format!("popup-visible after {} ms", p.opened.elapsed().as_millis()));
                }
                // resting: clicks in the gap strip reach what lies below
                let want = if out == 0.0 { card_px } else { None };
                if want != p.region {
                    win::set_region(h, want.map(|r| windows::Win32::Foundation::RECT { left: r[0], top: r[1], right: r[2], bottom: r[3] }));
                    p.region = want;
                }
            }
        }

        // closing
        if p.is_open() {
            let fg = p.hwnd.is_some_and(win::is_foreground);
            if esc && (focused || fg) {
                p.leave(Why::Escape);
            } else if p.blur.step(focused || fg, win::mouse_down(), hovering, p.pick_rx.is_some()) {
                p.leave(Why::Blur);
            }
        }

        // files and clicks
        let m = self.m.clone();
        if !dropped.is_empty() && p.is_open() {
            trace(&format!("popup dropped {}", dropped.len()));
            if let Some(s) = p.flow.files(ctx, &m, dropped) {
                self.popup_send(s);
            }
        }
        if let Some(files) = chosen.filter(|f| !f.is_empty()) {
            if let Some(s) = p.flow.files(ctx, &m, files) {
                self.popup_send(s);
            }
        }
        #[cfg(feature = "testhooks")]
        self.popup_test_pick(&mut p, ctx);
        for a in acts {
            match a {
                Act::Pick(pid) => {
                    if let Some(s) = p.flow.pick(&m, &pid) {
                        self.popup_send(s);
                    }
                }
                Act::ClearStage => p.flow.stage.items.clear(),
                Act::Choose => {
                    if p.pick_rx.is_none() {
                        let (tx, rx) = std::sync::mpsc::channel();
                        let c = ctx.clone();
                        std::thread::spawn(move || {
                            let files = rfd::FileDialog::new().pick_files().unwrap_or_default();
                            let _ = tx.send(files);
                            c.request_repaint();
                        });
                        p.pick_rx = Some(rx);
                    }
                }
                Act::OpenApp => {
                    p.leave(Why::App);
                    self.show_window(ctx);
                }
                Act::Settings => {
                    p.leave(Why::App);
                    self.open_settings(None);
                    self.show_window(ctx);
                }
                Act::CopyCode => self.copy_code(ctx),
                Act::PasteCode => {
                    p.leave(Why::App);
                    self.view = super::app::View::Main;
                    self.open_add_with_clipboard();
                    self.show_window(ctx);
                }
                Act::OpenContact(pid) => {
                    p.leave(Why::App);
                    self.select(&pid);
                    self.show_window(ctx);
                }
            }
        }
        p.flow.stage.poll();

        // frames: while moving, while a click elsewhere may be closing it, while "Sent" shows
        let moving = p.hwnd.is_none() || p.shown < 1.0 || p.leaving.is_some();
        if moving || p.blur.armed && !(focused || p.hwnd.is_some_and(win::is_foreground)) {
            ctx.request_repaint_after(Duration::from_millis(if moving { 0 } else { 30 }));
        } else if let Some(s) = &p.flow.sent {
            ctx.request_repaint_after(SENT_FOR.saturating_sub(s.at.elapsed()));
        } else if self.m.history.iter().any(|t| t.status.is_active()) {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        self.popup = Some(p);
    }

    #[cfg(feature = "testhooks")]
    fn popup_test_pick(&mut self, p: &mut Popup, ctx: &egui::Context) {
        let Some(tp) = p.test.as_mut() else { return };
        if tp.done || p.shown < 1.0 {
            return;
        }
        let first = self.m.contacts.iter().find(|c| stage::can_send(c)).map(|c| c.id.clone());
        let Some(pid) = first else { return };
        if tp.before {
            tp.done = true;
            trace("popup test-pick before the drop");
            p.flow.pick(&self.m, &pid);
        } else if !p.flow.stage.is_empty() && p.flow.stage.items.iter().all(|s| s.stats.is_some()) {
            tp.done = true;
            trace(&format!("popup test-pick after the drop ({} staged)", p.flow.stage.items.len()));
            let m = self.m.clone();
            if let Some(s) = p.flow.pick(&m, &pid) {
                self.popup_send(s);
            }
        }
        ctx.request_repaint_after(Duration::from_millis(50));
    }

    // ------------------------------------------------------------ drawing

    /// The card: head, friends, drop zone, running transfers (or "Sent to").
    pub fn popup_ui(&mut self, ui: &mut Ui, card: Rect, p: &mut Popup, hovering: bool) -> Vec<Act> {
        let th = th();
        let mut acts = Vec::new();
        ui.painter().rect(card, th.r_toast, th.s1, Stroke::new(1.0, th.toast_line), StrokeKind::Inside);
        let x0 = card.left() + PAD;
        let x1 = card.right() - PAD;
        let head = Rect::from_min_max(Pos2::new(x0, card.top() + PAD), Pos2::new(x1, card.top() + PAD + 30.0));
        self.popup_head(ui, head, &mut acts);
        let body = Rect::from_min_max(Pos2::new(x0, head.bottom() + 16.0), Pos2::new(x1, card.bottom() - PAD));
        if let Some(s) = p.flow.sent.clone() {
            sent_view(ui, body, &s);
            return acts;
        }
        let m = &self.m;
        let active: Vec<Transfer> = m.history.iter().rev().filter(|t| t.status.is_active()).take(MAX_TRANSFERS).cloned().collect();
        let lab_h = w::line_h(th.fs_tiny);
        let trans_h = if active.is_empty() { 0.0 } else { lab_h + 8.0 + active.len() as f32 * ROW - th.item_gap };
        let trans_top = body.bottom() - trans_h;
        let dz_bottom = if active.is_empty() { body.bottom() } else { trans_top - 16.0 };
        let dz = Rect::from_min_max(Pos2::new(x0, dz_bottom - DROP_H), Pos2::new(x1, dz_bottom));
        let list = Rect::from_min_max(body.min, Pos2::new(x1, dz.top() - 14.0));
        self.popup_friends(ui, list, p, &mut acts);
        self.popup_drop(ui, dz, p, hovering || p.shot_drag, &mut acts);
        if !active.is_empty() {
            let g = w::caps(ui, t().popup_transfers, th.muted);
            w::draw_in_line(ui.painter(), x0, trans_top, lab_h, g);
            let mut y = trans_top + lab_h + 8.0;
            for tr in &active {
                let r = Rect::from_min_size(Pos2::new(x0 - 6.0, y), Vec2::new(x1 - x0 + 12.0, ROW - th.item_gap));
                if transfer_row(ui, &self.m, r, tr) {
                    acts.push(Act::OpenContact(tr.peer.clone()));
                }
                y += ROW;
            }
        }
        acts
    }

    fn popup_head(&self, ui: &mut Ui, head: Rect, acts: &mut Vec<Act>) {
        let th = th();
        let tx = t();
        let cy = head.center().y;
        let mark = logo::paint(ui.painter(), Pos2::new(head.left(), cy - th.logo_mark / 2.0), th.logo_mark, Art::Mark, egui::Color32::WHITE);
        logo::paint(ui.painter(), Pos2::new(mark.right() + 9.0, cy - th.logo_word / 2.0 - 0.5), th.logo_word, Art::Wordmark, egui::Color32::WHITE);
        let gear = Rect::from_min_size(Pos2::new(head.right() - 30.0, cy - 15.0), Vec2::splat(30.0));
        let resp = ui.interact(gear, ui.id().with("popup-gear"), Sense::click());
        ui.painter().rect_filled(gear, th.r_btn, if resp.hovered() { th.s3 } else { th.s2 });
        w::icon(ui.painter(), gear.center(), icons::SETTINGS, 15.0, if resp.hovered() { th.text } else { th.muted });
        if resp.on_hover_text(tx.settings).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            acts.push(Act::Settings);
        }
        let label = fill(tx.open_app, &[]);
        let b = Btn::new(&label).icon(icons::EXTERNAL_LINK).small();
        let bw = b.natural_width(ui);
        let br = Rect::from_min_size(Pos2::new(gear.left() - 6.0 - bw, cy - th.btn_sm_h / 2.0), Vec2::new(bw, th.btn_sm_h));
        if b.show_at(ui, br, ui.id().with("popup-open")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            acts.push(Act::OpenApp);
        }
    }

    fn popup_friends(&mut self, ui: &mut Ui, list: Rect, p: &mut Popup, acts: &mut Vec<Act>) {
        let th = th();
        let tx = t();
        let mut friends: Vec<Contact> = self.m.contacts.iter().filter(|c| stage::can_send(c)).cloned().collect();
        friends.sort_by_key(|c| (!self.m.online(&c.id), c.kind != ContactKind::Friend, c.name.to_lowercase()));
        let lab_h = w::line_h(th.fs_tiny);
        if friends.is_empty() {
            // nobody to send to: the two ways to add a friend, as on the start page
            let g = w::galley(ui, tx.add_first, font(th.fs_title, W::Head), th.text);
            let total = g.size().y + 16.0 + th.btn_h;
            let y = list.center().y - total / 2.0;
            let gw = g.size().x;
            w::draw_galley(ui.painter(), Pos2::new(list.center().x - gw / 2.0, y), g);
            let gap = 8.0;
            let bw = (list.width() - gap) / 2.0;
            let by = y + total - th.btn_h;
            let copied = self.just_copied();
            let (ic, label) = if copied { (icons::CHECK, tx.copied) } else { (icons::COPY, tx.copy_code) };
            let b1 = Rect::from_min_size(Pos2::new(list.left(), by), Vec2::new(bw, th.btn_h));
            let b2 = Rect::from_min_size(Pos2::new(list.left() + bw + gap, by), Vec2::new(bw, th.btn_h));
            if Btn::new(label).icon(ic).show_at(ui, b1, ui.id().with("popup-copy")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                acts.push(Act::CopyCode);
            }
            if Btn::new(tx.choice_paste).icon(icons::CLIPBOARD_PASTE).show_at(ui, b2, ui.id().with("popup-paste")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                acts.push(Act::PasteCode);
            }
            return;
        }
        let staged = !p.flow.stage.is_empty();
        let label = if staged { tx.popup_pick } else { tx.friends };
        let g = w::caps(ui, label, if staged { th.accent } else { th.muted });
        w::draw_in_line(ui.painter(), list.left(), list.top(), lab_h, g);
        let rows = Rect::from_min_max(Pos2::new(list.left() - 6.0, list.top() + lab_h + 8.0), Pos2::new(list.right() + 6.0, list.bottom()));
        let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(rows).id_salt("popup-friends"));
        lui.set_clip_rect(rows.intersect(ui.clip_rect()));
        let sel = p.flow.sel.clone();
        let shot_hover = p.shot_hover.clone();
        egui::ScrollArea::vertical().id_salt("popup-friends-scroll").auto_shrink([false, false]).show(&mut lui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            for c in &friends {
                // 40 px row plus a 4 px gap: hover and selection fills never touch
                let (outer, _) = ui.allocate_exact_size(Vec2::new(rows.width(), ROW), Sense::hover());
                let r = Rect::from_min_size(outer.min, Vec2::new(outer.width(), ROW - th.item_gap));
                let resp = ui.interact(r, ui.id().with(("popup-pick", &c.id)), Sense::click());
                let hovered = resp.hovered() || shot_hover.as_deref() == Some(c.id.as_str());
                let selected = !staged && sel.as_deref() == Some(c.id.as_str());
                let fill_c = if selected {
                    th.s2
                } else if hovered {
                    if staged {
                        th.s2
                    } else {
                        th.hover
                    }
                } else {
                    th.s1
                };
                if fill_c != th.s1 {
                    ui.painter().rect_filled(r, th.r_item, fill_c);
                }
                let online = self.m.online(&c.id);
                let offline_friend = c.kind == ContactKind::Friend && !online;
                w::avatar(ui.painter(), Pos2::new(r.left() + 10.0 + 15.0, r.center().y), 30.0, &c.name, w::avatar_color(&c.id), online, offline_friend, fill_c);
                let col = if offline_friend { alpha(th.text, th.offline_alpha) } else { th.text };
                let right_w = if staged && hovered {
                    let send_g = w::galley(ui, tx.send_to_btn, font(th.fs_small, W::Button), th.accent);
                    let sw = send_g.size().x;
                    w::icon(ui.painter(), Pos2::new(r.right() - 12.0 - 7.0, r.center().y), icons::SEND, 14.0, th.accent);
                    w::text_at(ui, r.right() - 12.0 - 14.0 - 6.0 - sw, r.center().y, send_g);
                    sw + 14.0 + 6.0 + 12.0
                } else if selected {
                    w::icon(ui.painter(), Pos2::new(r.right() - 12.0 - 8.0, r.center().y), icons::CHECK, 16.0, th.accent);
                    16.0 + 12.0
                } else {
                    0.0
                };
                let g = w::galley_trunc(ui, &c.name, font(th.fs_body, if selected { W::Semibold } else { W::Regular }), col, r.width() - 51.0 - right_w - 8.0);
                w::text_at(ui, r.left() + 10.0 + 30.0 + 11.0, r.center().y, g);
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    acts.push(Act::Pick(c.id.clone()));
                }
            }
        });
    }

    fn popup_drop(&self, ui: &mut Ui, dz: Rect, p: &Popup, hovering: bool, acts: &mut Vec<Act>) {
        let th = th();
        let tx = t();
        let sel = p.flow.sel.clone().filter(|pid| self.m.contact(pid).is_some());
        let staged = !p.flow.stage.is_empty();
        let cy = dz.center().y;
        if hovering {
            ui.painter().rect_filled(dz, th.r_panel, alpha(th.accent, 0.06));
            w::dashed_rrect(ui.painter(), dz.shrink(0.75), th.r_panel, Stroke::new(1.5, th.accent));
            let label = match sel.as_deref().filter(|_| !staged) {
                Some(pid) => fill(tx.drop_to, &[("name", &self.m.name_of(pid))]),
                None => tx.drop_then_pick.to_string(),
            };
            let g = w::galley_trunc(ui, label, font(th.fs_body, W::Semibold), th.accent, dz.width() - 60.0);
            let total = 18.0 + 10.0 + g.size().x;
            let x = dz.center().x - total / 2.0;
            w::icon(ui.painter(), Pos2::new(x + 9.0, cy), icons::UPLOAD, 18.0, th.accent);
            w::text_at(ui, x + 28.0, cy, g);
            return;
        }
        w::dashed_rrect(ui.painter(), dz.shrink(0.75), th.r_panel, Stroke::new(1.5, if staged { th.accent } else { th.dash }));
        let tile = Rect::from_min_size(Pos2::new(dz.left() + 16.0, cy - 18.0), Vec2::splat(36.0));
        ui.painter().rect_filled(tile, th.r_tile, th.s2);
        let ic_col = if staged || sel.is_some() { th.accent } else { th.muted };
        w::icon(ui.painter(), tile.center(), icons::UPLOAD, th.icon, ic_col);
        let (title, sub, btn) = if staged {
            let (n, bytes, busy) = p.flow.stage.totals();
            let title = if busy {
                format!("{} · {}", if n == 1 { tx.one_file.to_string() } else { fill(tx.files_n, &[("n", &n.to_string())]) }, tx.counting)
            } else if n == 1 {
                fill(tx.ready_one, &[("size", &huck::fmt::size(bytes))])
            } else {
                fill(tx.ready_n, &[("n", &n.to_string()), ("size", &huck::fmt::size(bytes))])
            };
            let paths: Vec<PathBuf> = p.flow.stage.items.iter().map(|s| s.path.clone()).collect();
            // only the cross: the line "25 Dateien bereit · 1,4 GB" needs the room
            (title, what_line(&paths), Btn::new("").icon(icons::X).small())
        } else {
            let sub = match &sel {
                Some(pid) => fill(tx.popup_drop_to, &[("name", &self.m.name_of(pid))]),
                None => tx.popup_drop_pick.to_string(),
            };
            (tx.popup_drop.to_string(), sub, Btn::new(tx.choose).small())
        };
        let bw = btn.natural_width(ui);
        let br = Rect::from_min_size(Pos2::new(dz.right() - 14.0 - bw, cy - th.btn_sm_h / 2.0), Vec2::new(bw, th.btn_sm_h));
        let tw = br.left() - 12.0 - (tile.right() + 12.0);
        let g1 = w::galley_trunc(ui, title, font(th.fs_ui, W::Semibold), th.text, tw);
        let g2 = w::galley_trunc(ui, sub, font(th.fs_small, W::Regular), th.muted, tw);
        let (h1, h2) = (g1.size().y, g2.size().y);
        let ty = cy - (h1 + 2.0 + h2) / 2.0;
        w::draw_galley(ui.painter(), Pos2::new(tile.right() + 12.0, ty), g1);
        w::draw_galley(ui.painter(), Pos2::new(tile.right() + 12.0, ty + h1 + 2.0), g2);
        let resp = btn.show_at(ui, br, ui.id().with("popup-dz-btn")).on_hover_cursor(egui::CursorIcon::PointingHand);
        let resp = if staged { resp.on_hover_text(tx.cancel) } else { resp };
        if resp.clicked() {
            acts.push(if staged { Act::ClearStage } else { Act::Choose });
        }
    }
}

/// "Sent to Finn": volt tile with a check, name, what went out.
fn sent_view(ui: &mut Ui, body: Rect, s: &Sent) {
    let th = th();
    let c = body.center();
    let g1 = w::galley_trunc(ui, fill(t().popup_sent, &[("name", &s.name)]), font(th.fs_page, W::Head), th.text, body.width());
    let g2 = w::galley_trunc(ui, &s.what, font(th.fs_small, W::Regular), th.muted, body.width());
    let total = 56.0 + 20.0 + g1.size().y + 6.0 + g2.size().y;
    let mut y = c.y - total / 2.0 - 10.0;
    let tile = Rect::from_center_size(Pos2::new(c.x, y + 28.0), Vec2::splat(56.0));
    ui.painter().rect_filled(tile, th.r_tile + 4.0, th.accent);
    w::icon(ui.painter(), tile.center(), icons::CHECK, 26.0, th.on_accent);
    y += 56.0 + 20.0;
    let (w1, h1) = (g1.size().x, g1.size().y);
    w::draw_galley(ui.painter(), Pos2::new(c.x - w1 / 2.0, y), g1);
    y += h1 + 6.0;
    let w2 = g2.size().x;
    w::draw_galley(ui.painter(), Pos2::new(c.x - w2 / 2.0, y), g2);
}

/// One running transfer: file tile, name, who, progress or what it waits for.
/// Returns true when clicked.
fn transfer_row(ui: &mut Ui, m: &Model, r: Rect, tr: &Transfer) -> bool {
    let th = th();
    let tx = t();
    let resp = ui.interact(r, ui.id().with(("popup-tr", tr.id)), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, th.r_item, th.hover);
    }
    let (ic, name, _) = super::notify::what(tr);
    let tile = Rect::from_min_size(Pos2::new(r.left() + 6.0, r.center().y - 15.0), Vec2::splat(30.0));
    ui.painter().rect_filled(tile, th.r_small, th.s2);
    w::icon(ui.painter(), tile.center(), ic, th.icon_small + 1.0, th.muted);
    let who = fill(if tr.dir == Dir::Out { tx.popup_to } else { tx.from }, &[("name", &m.name_of(&tr.peer))]);
    let x = tile.right() + 10.0;
    let right = r.right() - 8.0;
    let g_who = w::galley_trunc(ui, who, font(th.fs_small, W::Regular), th.muted, 110.0);
    let ww = g_who.size().x;
    let g_name = w::galley_trunc(ui, name, font(th.fs_ui, W::Semibold), th.text, right - ww - 8.0 - x);
    let top = r.top() + 4.0;
    let h1 = g_name.size().y;
    w::draw_galley(ui.painter(), Pos2::new(x, top), g_name);
    w::draw_galley(ui.painter(), Pos2::new(right - ww, top + (h1 - g_who.size().y) / 2.0), g_who);
    let y2 = top + h1 + 5.0;
    match (&tr.status, &tr.progress) {
        (Status::Running, Some(pg)) => {
            let frac = pg.done as f32 / pg.total.max(1) as f32;
            let pct = w::galley(ui, format!("{} %", (frac * 100.0).floor() as u32), font(th.fs_small, W::Regular), th.muted);
            let pw = pct.size().x;
            let bar = Rect::from_min_max(Pos2::new(x, y2 + 1.0), Pos2::new(right - pw - 10.0 - th.pbar_tip / 2.0, y2 + 1.0 + th.pbar_h - 2.0));
            w::progress(ui.painter(), bar, frac);
            w::draw_galley(ui.painter(), Pos2::new(right - pw, bar.center().y - pct.size().y / 2.0), pct);
        }
        (st, _) => {
            let s = match st {
                Status::Preparing => tx.preparing.to_string(),
                Status::Waiting if tr.dir == Dir::Out => tx.waiting_for_them.to_string(),
                Status::Waiting => tx.waiting_for_you.to_string(),
                Status::Verifying => format!("{} …", tx.verifying),
                _ => String::new(),
            };
            let g = w::galley_trunc(ui, s, font(th.fs_small, W::Regular), th.muted, right - x);
            w::draw_galley(ui.painter(), Pos2::new(x, y2 - 2.0), g);
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use huck::model::{Contact, ContactKind};

    fn model() -> Model {
        let c = |id: &str, name: &str, kind| Contact {
            id: id.into(),
            name: name.into(),
            kind,
            added: chrono::Local::now(),
            token: None,
            notify_pending: false,
        };
        Model {
            contacts: vec![c("finn", "Finn", ContactKind::Friend), c("kev", "Kev", ContactKind::New)],
            ..Model::default()
        }
    }

    fn temp_files(tag: &str) -> (PathBuf, Vec<PathBuf>) {
        let dir = std::env::temp_dir().join(format!("huck-popup-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Ordner")).unwrap();
        std::fs::write(dir.join("a.txt"), b"hello").unwrap();
        std::fs::write(dir.join("Ordner").join("b.txt"), b"world").unwrap();
        (dir.clone(), vec![dir.join("a.txt"), dir.join("Ordner")])
    }

    /// (a) friend first, then files: they go out at once.
    #[test]
    fn friend_then_files() {
        let ctx = egui::Context::default();
        let m = model();
        let (dir, files) = temp_files("a");
        let mut f = Flow::default();
        assert_eq!(f.pick(&m, "finn"), None);
        assert_eq!(f.sel.as_deref(), Some("finn"));
        let s = f.files(&ctx, &m, files.clone()).expect("sent");
        assert_eq!(s, Send { pid: "finn".into(), paths: files });
        assert!(f.stage.is_empty());
        let sent = f.sent.clone().unwrap();
        assert_eq!((sent.name.as_str(), sent.what.as_str()), ("Finn", "a.txt and 1 more"));
        // nothing more while "Sent" shows
        assert_eq!(f.pick(&m, "finn"), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// (b) files first (staged), then a click on a friend sends them.
    #[test]
    fn files_then_friend() {
        let ctx = egui::Context::default();
        let m = model();
        let (dir, files) = temp_files("b");
        let mut f = Flow::default();
        assert_eq!(f.files(&ctx, &m, files.clone()), None);
        assert_eq!(f.stage.items.len(), 2);
        assert!(f.sent.is_none());
        // a stranger cannot receive: nothing happens
        assert_eq!(f.pick(&m, "kev"), None);
        assert_eq!(f.stage.items.len(), 2);
        let s = f.pick(&m, "finn").expect("sent");
        assert_eq!(s.pid, "finn");
        assert_eq!(s.paths, files);
        assert!(f.stage.is_empty() && f.sent.is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Friend picked but files already staged: a new drop adds to them.
    #[test]
    fn staged_files_wait_for_a_click() {
        let ctx = egui::Context::default();
        let m = model();
        let (dir, files) = temp_files("c");
        let mut f = Flow::default();
        assert_eq!(f.files(&ctx, &m, vec![files[0].clone()]), None);
        f.sel = Some("finn".into());
        assert_eq!(f.files(&ctx, &m, vec![files[1].clone()]), None);
        assert_eq!(f.stage.items.len(), 2);
        // clicking the selected friend again unselects only without staged files
        let mut g = Flow::default();
        g.pick(&m, "finn");
        g.pick(&m, "finn");
        assert_eq!(g.sel, None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tray_clicks() {
        let mut g = Gate::default();
        let t0 = Instant::now();
        assert_eq!(g.click(false, t0), Click::Open);
        assert_eq!(g.click(true, t0), Click::Close);
        // the click on the tray icon took the focus first: that click must not reopen
        g.closed(Why::Blur, t0);
        assert_eq!(g.click(false, t0 + Duration::from_millis(200)), Click::Ignore);
        // only once
        assert_eq!(g.click(false, t0 + Duration::from_millis(300)), Click::Open);
        // later clicks open again
        g.closed(Why::Blur, t0);
        assert_eq!(g.click(false, t0 + Duration::from_millis(900)), Click::Open);
        // closed by Escape or after sending: the next click opens
        g.closed(Why::Escape, t0);
        assert_eq!(g.click(false, t0 + Duration::from_millis(10)), Click::Open);
    }

    #[test]
    fn click_elsewhere() {
        let mut b = Blur::default();
        // never focused (foreground refused): never closes on its own
        assert!(!b.step(false, false, false, false));
        assert!(!b.step(true, false, false, false));
        // focus gone, button still down: maybe a drag starts
        assert!(!b.step(false, true, false, false));
        // the drag reaches the popup: stays, also after the drop
        assert!(!b.step(false, true, true, false));
        assert!(!b.step(false, false, false, false));
        // focused again (a friend clicked), then a plain click elsewhere
        assert!(!b.step(true, false, false, false));
        assert!(!b.step(false, true, false, false));
        assert!(b.step(false, false, false, false));
        // a file dialog of the popup does not close it
        let mut b = Blur::default();
        b.step(true, false, false, false);
        assert!(!b.step(false, false, false, true));
        assert!(!b.step(false, false, false, false));
    }

    #[test]
    fn placement() {
        let size = Vec2::new(360.0, 480.0);
        // 175 %: 2560x1600, taskbar 84 px at the bottom, icon near the right
        let mon = [0, 0, 2560, 1600];
        let work = [0, 0, 2560, 1516];
        let p = place(work, mon, 1.75, Some([2300, 1530, 2342, 1572]), size, 12.0);
        assert_eq!(p.side, Side::Bottom);
        assert_eq!(p.rect[3], 1516);
        assert_eq!(p.rect[3] - p.rect[1], 840 + 21);
        assert_eq!(p.rect[2] - p.rect[0], 630);
        // centered on the icon, but not past the gap to the edge
        assert_eq!(p.rect[2], 2560 - 21);
        // 200 %, second monitor left of the main one (negative coordinates)
        let mon = [-3840, 0, 0, 2160];
        let work = [-3840, 0, 0, 2064];
        let p = place(work, mon, 2.0, Some([-1000, 2080, -952, 2128]), size, 12.0);
        assert_eq!(p.rect, [-1336, 2064 - 960 - 24, -616, 2064]);
        // no icon rectangle: the corner
        let p = place(work, mon, 2.0, None, size, 12.0);
        assert_eq!(p.rect[2], -24);
        // taskbar on top and on the left
        let p = place([0, 48, 1920, 1080], [0, 0, 1920, 1080], 1.0, Some([1800, 10, 1824, 34]), size, 12.0);
        assert_eq!((p.side, p.rect[1], p.rect[3]), (Side::Top, 48, 48 + 480 + 12));
        let p = place([60, 0, 1920, 1080], [0, 0, 1920, 1080], 1.0, Some([20, 1000, 44, 1024]), size, 12.0);
        assert_eq!((p.side, p.rect[0], p.rect[2], p.rect[3]), (Side::Left, 60, 60 + 360 + 12, 1080 - 12));
    }

    #[test]
    fn card_and_slide() {
        let full = Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 492.0));
        let c = card_rect(full, Side::Bottom, 12.0);
        assert_eq!(c.size(), Vec2::new(360.0, 480.0));
        assert_eq!(slide(Side::Bottom, 0.0, c, 12.0), Vec2::ZERO);
        // fully out: the card sits below the window, behind the taskbar edge
        assert_eq!(c.translate(slide(Side::Bottom, 1.0, c, 12.0)).top(), full.bottom());
    }
}
