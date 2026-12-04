//! Notifications bottom right: one borderless, always-on-top, never-activating
//! window per notification, stacked above the taskbar of the monitor under the
//! mouse. The same card shows offer, progress and result.
//!
//! Each window reaches from the card to the right edge of the work area: the
//! card slides in from that edge and out to it (the window clips it, so nothing
//! spills onto a neighbouring monitor). When a card leaves, the ones above it
//! move down. Outside the card the window is transparent and, once the card
//! rests, clipped away (`SetWindowRgn`), so clicks reach what lies below.

use super::theme::{alpha, font, th, W};
use super::scanbox;
use super::w::{self, Btn, Kind};
use super::{icons, win};
use egui::{Margin, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use huck::brand;
use huck::fmt;
use huck::i18n::{fill, t};
use huck::model::{ContactKind, Model, Status, Transfer, Unit};
use huck::scan::{is_program, Fate};

const MAX_VISIBLE: usize = 4;
/// Every card slides out on its own after resting this long (offer, request,
/// progress, done, threat alike). Hovering pauses it; leaving starts it anew.
/// The service keeps a running transfer and an open offer or request; the
/// main window shows them.
pub const AUTO_HIDE: Duration = Duration::from_secs(5);
/// Smallest gap between the left and the right footer link (logical px).
const FOOT_GAP: f32 = 12.0;
/// Distance between card and screen edge / taskbar (logical px).
const EDGE: f32 = 12.0;
/// Slide in (ease-out) and out (ease-in).
const SLIDE_IN: Duration = Duration::from_millis(230);
const SLIDE_OUT: Duration = Duration::from_millis(180);
/// Time constant of the restacking move.
const RESTACK_TAU: f32 = 0.055;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NKind {
    Offer(u64),
    Request(String),
    /// An outgoing transfer started from the tray popup.
    Out(u64),
}

#[derive(Debug, Clone)]
pub enum Action {
    Accept(u64),
    AcceptUnchecked(u64),
    Decline(u64),
    Cancel(u64),
    SkipScan(u64),
    DeleteKept(u64),
    Block(String),
    SaveContact(String),
    AcceptRequest(String),
    DeclineRequest(String),
    OpenApp(String),
    ShowInFolder(PathBuf),
    OpenFile(PathBuf),
    /// Open a folder (the download folder from the footer).
    OpenFolder(PathBuf),
    Dismiss,
}

pub struct Note {
    pub key: u64,
    pub kind: NKind,
    /// Resting, not hovered, since then; `AUTO_HIDE` later the card leaves.
    idle_since: Option<Instant>,
    /// What the card showed last frame; a new phase restarts the timer.
    phase: Phase,
    hwnd: Option<win::HWND>,
    /// Card size (logical) measured last frame: window and region follow it.
    h: f32,
    w: f32,
    /// Scale of the note's own viewport (None until it has been painted).
    ppp: Option<f32>,
    placed: Option<(i32, i32)>,
    hovered: bool,
    /// Slide-in progress 0..1, advancing once the window exists.
    shown: f32,
    /// Sliding out (progress 0..1); removed when done. The card keeps showing
    /// what it showed.
    leaving: Option<(f32, Box<Model>)>,
    /// Current top edge (physical px), moving towards its slot.
    y: Option<f32>,
    /// Region set for the resting card (window coordinates).
    region: Option<(i32, i32, i32, i32)>,
}

#[derive(Default)]
pub struct Notifier {
    pub notes: Vec<Note>,
    next: u64,
    area: Option<(windows::Win32::Foundation::RECT, f32)>,
    last_frame: Option<Instant>,
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn ease_in(t: f32) -> f32 {
    t.clamp(0.0, 1.0).powi(3)
}

/// What the card for an offer should show right now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Ask,
    Progress,
    Done,
    Ended,
    Gone,
}

/// The same for an outgoing transfer: waiting for the friend, sending, sent,
/// declined or failed (shown), canceled by us (gone).
pub fn out_phase(tr: Option<&Transfer>) -> Phase {
    match tr.map(|t| &t.status) {
        None => Phase::Gone,
        Some(Status::Waiting) | Some(Status::Preparing) => Phase::Ask,
        Some(Status::Running) | Some(Status::Verifying) => Phase::Progress,
        Some(Status::Done) | Some(Status::Quarantined) => Phase::Done,
        Some(Status::Canceled { by_me: true }) => Phase::Gone,
        Some(_) => Phase::Ended,
    }
}

pub fn phase(tr: Option<&Transfer>) -> Phase {
    match tr.map(|t| &t.status) {
        None => Phase::Gone,
        Some(Status::Waiting) => Phase::Ask,
        Some(Status::Running) | Some(Status::Verifying) | Some(Status::Preparing) => Phase::Progress,
        Some(Status::Done) | Some(Status::Quarantined) => Phase::Done,
        Some(Status::Declined) | Some(Status::Canceled { by_me: true }) => Phase::Gone,
        Some(_) => Phase::Ended,
    }
}

impl Notifier {
    pub fn push(&mut self, kind: NKind) {
        if self.notes.iter().any(|n| n.kind == kind) {
            return;
        }
        self.next += 1;
        self.notes.push(Note {
            key: self.next,
            kind,
            idle_since: None,
            phase: Phase::Ask,
            hwnd: None,
            h: 160.0,
            w: th().toast_w,
            ppp: None,
            placed: None,
            hovered: false,
            shown: 0.0,
            leaving: None,
            y: None,
            region: None,
        });
    }

    /// The notes on screen keep the process alive (also while sliding out).
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    /// Start sliding a note out; it keeps showing `m` meanwhile.
    fn leave(n: &mut Note, m: &Model) {
        if n.leaving.is_none() {
            n.leaving = Some((0.0, Box::new(m.clone())));
        }
    }

    /// Slide out notes whose subject is gone or which timed out (`AUTO_HIDE`);
    /// drop the ones that finished sliding out.
    fn prune(&mut self, m: &Model) {
        let now = Instant::now();
        for n in self.notes.iter_mut() {
            if n.leaving.is_some() {
                continue;
            }
            let (exists, ph) = match &n.kind {
                NKind::Request(pid) => (m.requests.iter().any(|r| &r.id == pid), Phase::Ask),
                NKind::Offer(tid) => {
                    let ph = phase(m.transfer(*tid));
                    (ph != Phase::Gone, ph)
                }
                NKind::Out(tid) => {
                    let ph = out_phase(m.transfer(*tid));
                    (ph != Phase::Gone, ph)
                }
            };
            // the timer runs while the card rests and the mouse is elsewhere;
            // new content (accepted, finished) gets its own AUTO_HIDE
            // (started right here: a pass that sees a new phase may be the
            // last one for a while, and the wake-up below needs the timer)
            if n.hovered || n.hwnd.is_none() || n.shown < 1.0 {
                n.idle_since = None;
            } else if ph != n.phase || n.idle_since.is_none() {
                n.idle_since = Some(now);
            }
            n.phase = ph;
            let timed_out = n.idle_since.is_some_and(|t| now.duration_since(t) >= AUTO_HIDE);
            let stay = exists && !timed_out;
            if !stay {
                if n.hwnd.is_none() {
                    n.leaving = Some((1.0, Box::default()));
                } else {
                    // the card keeps what it showed a moment ago while it slides out
                    let mut frozen = m.clone();
                    if let NKind::Request(pid) = &n.kind {
                        if !frozen.requests.iter().any(|r| &r.id == pid) {
                            frozen.requests.push(huck::model::Request {
                                id: pid.clone(),
                                name: m.name_of(pid),
                                at: chrono::Local::now(),
                            });
                        }
                    }
                    Self::leave(n, &frozen);
                }
            }
        }
        self.notes.retain(|n| n.leaving.as_ref().is_none_or(|(p, _)| *p < 1.0));
        if self.notes.is_empty() {
            self.area = None;
        }
    }

    /// Show all notification windows. Returns the clicked actions.
    pub fn show(&mut self, ctx: &egui::Context, m: &Model) -> Vec<Action> {
        self.prune(m);
        let mut actions = Vec::new();
        if self.notes.is_empty() {
            self.last_frame = None;
            return actions;
        }
        let th = th();
        let now = Instant::now();
        // frame-advanced, at most 1/30 s per pass: a slow first frame (cold
        // GL start) never swallows the animation
        let dt = self.last_frame.map_or(0.0, |t| (now - t).as_secs_f32()).min(1.0 / 30.0);
        self.last_frame = Some(now);
        // a card that came to rest this pass needs one more pass: only then
        // does `prune` start its AUTO_HIDE timer (and ask for the wake-up)
        let mut came_to_rest = false;
        for (i, n) in self.notes.iter_mut().enumerate() {
            if let Some((p, _)) = n.leaving.as_mut() {
                *p = if i < MAX_VISIBLE { *p + dt / SLIDE_OUT.as_secs_f32() } else { 1.0 };
            } else if n.hwnd.is_some() && n.shown < 1.0 {
                n.shown = (n.shown + dt / SLIDE_IN.as_secs_f32()).min(1.0);
                came_to_rest |= n.shown >= 1.0;
            }
        }
        // anchor monitor: chosen when the first note of a stack appears
        let (area, scale) = *self.area.get_or_insert_with(win::work_area_at_cursor);
        let mg = th.toast_margin;
        let pid = std::process::id();
        let mut bottom = area.bottom as f32 - (EDGE - mg) * scale;
        let mut animating = came_to_rest;
        for n in self.notes.iter_mut().take(MAX_VISIBLE) {
            let title = format!("{} {} {}", brand::APP_NAME, pid, n.key);
            // physical px use the note's own viewport scale once known (a window
            // may sit on a monitor whose scale differs from the anchor's)
            let s = n.ppp.unwrap_or(scale);
            // the window reaches the right edge of the work area; the card
            // (its measured size, not the constant) rests EDGE inside it
            let win_w = mg + n.w + EDGE;
            let x = area.right - (win_w * s).round() as i32;
            let size = Vec2::new(win_w, n.h + 2.0 * mg);
            let phys_h = size.y * s;
            let slot = (bottom - phys_h).round();
            // next card ends `toast_gap` above this card's slot
            bottom = slot + (2.0 * mg - th.toast_gap) * s;
            // restack smoothly: the top edge moves towards its slot
            let y_now = match n.y {
                None => slot,
                Some(y) if (y - slot).abs() < 0.5 => slot,
                Some(y) => {
                    animating = true;
                    y + (slot - y) * (1.0 - (-dt / RESTACK_TAU).exp())
                }
            };
            n.y = Some(y_now);
            let y = y_now.round() as i32;
            // horizontal slide: 0 = resting, 1 = just outside the right edge
            let out_frac = match &n.leaving {
                Some((p, _)) => ease_in(*p),
                None => 1.0 - ease_out(n.shown),
            };
            if out_frac > 0.0 || n.leaving.is_some() {
                animating = true;
            }
            let dx = out_frac * (n.w + EDGE + 2.0);
            let mut local = Vec::new();
            let mut measured = Vec2::new(n.w, n.h);
            let mut card_px = None;
            let mut ppp = s;
            let mut hovered = false;
            let kind = n.kind.clone();
            let model: &Model = n.leaving.as_ref().map(|(_, fm)| fm.as_ref()).unwrap_or(m);
            let vid = egui::ViewportId::from_hash_of(("huck-note", n.key));
            ctx.show_viewport_immediate(
                vid,
                egui::ViewportBuilder::default()
                    .with_title(title.clone())
                    .with_inner_size(size)
                    .with_position(Pos2::new(x as f32 / s, y as f32 / s))
                    .with_decorations(false)
                    .with_transparent(true)
                    .with_always_on_top()
                    .with_active(false)
                    .with_taskbar(false)
                    .with_resizable(false),
                |ui, _| {
                    let full = ui.max_rect();
                    let r = Rect::from_min_size(Pos2::new(full.left() + mg + dx, full.top() + mg), Vec2::new(th.toast_w, full.height() - 2.0 * mg));
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
                    child.set_clip_rect(full);
                    measured = card(&mut child, model, &kind, &mut local);
                    let cr = Rect::from_min_size(r.min, measured);
                    ppp = ui.ctx().pixels_per_point();
                    // the card in window pixels, with the viewport's real scale
                    let rel = cr.translate(-full.min.to_vec2());
                    card_px = Some((
                        (rel.left() * ppp).floor() as i32 - 1,
                        (rel.top() * ppp).floor() as i32 - 1,
                        (rel.right() * ppp).ceil() as i32 + 1,
                        (rel.bottom() * ppp).ceil() as i32 + 1,
                    ));
                    hovered = ui.ctx().input(|i| i.pointer.hover_pos().is_some_and(|p| cr.contains(p)));
                },
            );
            n.hovered = hovered && n.leaving.is_none();
            if n.ppp.is_none_or(|p| (p - ppp).abs() > 0.001) {
                if (ppp - scale).abs() > 0.001 {
                    super::link::trace(&format!("note-window {} viewport scale {ppp} differs from monitor scale {scale}", n.key));
                }
                n.ppp = Some(ppp);
                n.placed = None;
                n.region = None;
            }
            if (measured.y - n.h).abs() > 0.5 || (measured.x - n.w).abs() > 0.5 {
                if (measured.x - n.w).abs() > 0.5 {
                    super::link::trace(&format!("note-window {} card width {} (toast_w {})", n.key, measured.x, th.toast_w));
                }
                n.h = measured.y;
                n.w = measured.x;
                n.region = None;
                n.placed = None;
                ctx.send_viewport_cmd_to(vid, egui::ViewportCommand::InnerSize(Vec2::new(mg + n.w + EDGE, n.h + 2.0 * mg)));
            }
            if n.hwnd.is_none() {
                if let Some(h) = win::find_window(&title) {
                    let (st, ex) = win::styles(h);
                    win::make_noactivate_topmost(h, true);
                    win::make_frameless(h);
                    let (st2, ex2) = win::styles(h);
                    n.hwnd = Some(h);
                    animating = true;
                    super::link::trace(&format!("note-window {} style {st:#x} ex {ex:#x} -> style {st2:#x} ex {ex2:#x}", n.key));
                } else {
                    ctx.request_repaint_after(Duration::from_millis(30));
                }
            }
            if let Some(h) = n.hwnd {
                // winit may restore its caption styles on some changes
                if win::make_frameless(h) {
                    super::link::trace(&format!("note-window {} frame styles restored by winit, stripped again", n.key));
                }
                if n.placed != Some((x, y)) {
                    win::set_topmost_pos(h, x, y);
                    n.placed = Some((x, y));
                }
                // resting: only the card takes clicks; moving: the whole window
                let want = if out_frac == 0.0 && n.leaving.is_none() { card_px } else { None };
                if want != n.region {
                    win::set_region(
                        h,
                        want.map(|(left, top, right, bottom)| windows::Win32::Foundation::RECT { left, top, right, bottom }),
                    );
                    n.region = want;
                }
            }
            for a in local {
                actions.push(a);
                if matches!(actions.last(), Some(Action::Dismiss)) {
                    actions.pop();
                    if n.leaving.is_none() {
                        n.leaving = Some((0.0, Box::new(m.clone())));
                    }
                    n.hovered = false;
                }
            }
        }
        if animating {
            ctx.request_repaint();
        } else if let Some(due) = self.notes.iter().filter_map(|n| n.idle_since).min() {
            // no steady repaint while resting: wake once when the next card is due
            ctx.request_repaint_after((due + AUTO_HIDE).saturating_duration_since(Instant::now()));
        }
        actions
    }
}

// ------------------------------------------------------------------ card

/// Icon, title and second line for what a transfer carries: one file
/// ("clip.mp4", "1.8 GB"), one folder ("Fotos", "24 files · 1.3 GB") or
/// several things ("Fotos and 2 more", "26 files · 1.4 GB").
pub fn what(tr: &Transfer) -> (char, String, String) {
    let units = tr.units();
    let Some(&u) = units.first() else {
        return (icons::FILE, String::new(), String::new());
    };
    let (name, _, size) = tr.unit_info(u);
    let ic = match u {
        Unit::Folder(_) => icons::FOLDER,
        Unit::File(_) => icons::for_file(&name),
    };
    let title = if units.len() > 1 {
        format!("{name} {}", fill(t().and_more, &[("n", &(units.len() - 1).to_string())]))
    } else {
        name
    };
    let sub = if units.len() == 1 && matches!(u, Unit::File(_)) {
        fmt::size(size)
    } else {
        super::stage::files_line(tr.files.len() as u64, tr.total_size())
    };
    (ic, title, sub)
}

/// The file box (`.nt .file`): icon tile, name, one line below.
fn file_line(ui: &mut Ui, ic: char, ic_color: egui::Color32, name: &str, sub: &str) {
    let th = th();
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 62.0), Sense::hover());
    let p = ui.painter();
    p.rect(rect, th.r_card, th.bg, Stroke::new(1.0, th.line), StrokeKind::Inside);
    let tile = Rect::from_min_size(Pos2::new(rect.left() + 12.0, rect.center().y - 20.0), Vec2::splat(40.0));
    p.rect_filled(tile, th.r_tile, th.s2);
    w::icon(p, tile.center(), ic, th.icon_file, ic_color);
    let tx = tile.right() + 12.0;
    let tw = rect.right() - 12.0 - tx;
    let g1 = w::galley_trunc(ui, name, font(th.fs_body, W::Semibold), th.text, tw);
    let g2 = w::galley_trunc(ui, sub, font(th.fs_small, W::Regular), th.muted, tw);
    let total = g1.size().y + 3.0 + g2.size().y;
    let y0 = rect.center().y - total / 2.0;
    let h1 = g1.size().y;
    w::draw_galley(ui.painter(), Pos2::new(tx, y0), g1);
    w::draw_galley(ui.painter(), Pos2::new(tx, y0 + h1 + 3.0), g2);
}

/// Folder shown to the user: last two path components ("Downloads\Huck").
fn short_dir(p: &std::path::Path) -> String {
    let parts: Vec<String> = p
        .components()
        .rev()
        .take(2)
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    parts.into_iter().rev().collect::<Vec<_>>().join("\\")
}

/// Draw one notification card into `ui`; returns its real size (logical).
/// Nothing inside may widen it beyond `toast_w`, but callers size windows
/// and regions after this, never after the constant.
pub fn card(ui: &mut Ui, m: &Model, kind: &NKind, actions: &mut Vec<Action>) -> Vec2 {
    let th = th();
    // flat like the mockup: surface, one line, no shadow
    let line = 1.0;
    let frame = egui::Frame::new()
        .fill(th.s1)
        .stroke(Stroke::new(line, th.toast_line))
        .corner_radius(th.r_toast)
        .inner_margin(Margin {
            left: 16,
            right: 16,
            top: 14,
            bottom: 16,
        });
    let salt = match kind {
        NKind::Offer(t) => format!("o{t}"),
        NKind::Request(p) => format!("r{p}"),
        NKind::Out(t) => format!("s{t}"),
    };
    let resp = ui.push_id(salt, |ui| frame.show(ui, |ui| {
        // egui adds the stroke to the frame's size: margins plus line on both sides
        ui.set_width(th.toast_w - 32.0 - 2.0 * line);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        match kind {
            NKind::Request(pid) => request_body(ui, m, pid, actions),
            NKind::Offer(tid) => match m.transfer(*tid) {
                Some(tr) => offer_body(ui, m, tr, actions),
                None => {
                    ui.add_space(1.0);
                }
            },
            NKind::Out(tid) => match m.transfer(*tid) {
                Some(tr) => out_body(ui, m, tr, actions),
                None => {
                    ui.add_space(1.0);
                }
            },
        }
    })).inner;
    resp.response.rect.size()
}

fn who_row(ui: &mut Ui, m: &Model, pid: &str, tpl: &str, actions: &mut Vec<Action>) {
    let th = th();
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::hover());
    let name = m.name_of(pid);
    w::avatar(ui.painter(), Pos2::new(rect.left() + 13.0, rect.center().y), 26.0, &name, w::avatar_color(pid), false, false, th.s1);
    let is_new = m.contact(pid).is_some_and(|c| c.kind == ContactKind::New)
        || (m.contact(pid).is_none() && !m.requests.iter().any(|r| r.id == pid));
    let tag_w = if is_new { 48.0 } else { 0.0 };
    let tx = rect.left() + 26.0 + 10.0;
    let g = w::name_line(ui, tpl, &name, th.fs_body, rect.right() - 30.0 - tag_w - tx);
    let gw = w::text_at(ui, tx, rect.center().y, g);
    if is_new {
        tag(ui, Pos2::new(tx + gw + 6.0, rect.center().y));
    }
    // close
    let xr = Rect::from_center_size(Pos2::new(rect.right() - 10.0, rect.center().y), Vec2::splat(24.0));
    let xresp = ui.interact(xr, ui.id().with(("x", pid)), Sense::click());
    if xresp.hovered() {
        ui.painter().rect_filled(xr, th.r_small, th.s2);
    }
    w::icon(ui.painter(), xr.center(), icons::X, 16.0, if xresp.hovered() { th.text } else { th.muted });
    if xresp.on_hover_text(t().close).clicked() {
        actions.push(Action::Dismiss);
    }
}

/// Small "NEU" tag in the warning color.
pub fn tag(ui: &Ui, left_center: Pos2) -> f32 {
    let th = th();
    let mut job = egui::text::LayoutJob::default();
    let mut f = egui::TextFormat::simple(font(th.fs_tiny, W::Bold), th.warn);
    f.extra_letter_spacing = 0.6;
    job.append(&t().tag_new.to_uppercase(), 0.0, f);
    let g = ui.painter().layout_job(job);
    let r = Rect::from_min_size(
        Pos2::new(left_center.x, left_center.y - 9.0),
        Vec2::new(g.size().x + 12.0, 18.0),
    );
    ui.painter().rect(r, th.r_tag, egui::Color32::TRANSPARENT, Stroke::new(1.0, th.warn_line), StrokeKind::Inside);
    let gh = g.size().y;
    w::draw_galley(ui.painter(), Pos2::new(r.left() + 6.0, r.center().y - gh / 2.0), g);
    r.width()
}

/// Row of buttons, all the same width (`.nt .bt`, flex 1).
fn acts(ui: &mut Ui, buttons: Vec<(Btn<'_>, Action)>, actions: &mut Vec<Action>) {
    let th = th();
    let width = ui.available_width();
    let gap = 8.0;
    let n = buttons.len().max(1) as f32;
    let bw = (width - gap * (n - 1.0)) / n;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, th.btn_lg_h), Sense::hover());
    for (i, (b, a)) in buttons.into_iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(rect.left() + i as f32 * (bw + gap), rect.top()), Vec2::new(bw, th.btn_lg_h));
        if b.large().show_at(ui, r, ui.id().with(("act", i))).clicked() {
            actions.push(a);
        }
    }
}

/// Footer label: plain text (cut at the end) or a template whose `{dir}` is
/// a path (cut at the front: "Saves to …\toss-downloads").
#[derive(Clone)]
enum FootText {
    Plain(String),
    Path(&'static str, String),
}

type Foot = (char, FootText, Action);

const FOOT_ICON: f32 = 14.0;
const FOOT_ICON_GAP: f32 = 6.0;

/// Template with `dir` filled in, shortened from the front component by
/// component ("…\last") until it fits `max_w`; a short path stays whole.
fn fit_path(ui: &Ui, tpl: &str, dir: &str, f: &egui::FontId, max_w: f32) -> String {
    let fits = |s: &str| w::galley(ui, s, f.clone(), egui::Color32::PLACEHOLDER).size().x <= max_w;
    let full = fill(tpl, &[("dir", dir)]);
    if fits(&full) {
        return full;
    }
    let parts: Vec<&str> = dir.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    let mut last = full;
    for k in (1..parts.len().max(1)).rev() {
        let tail = format!("…\\{}", parts[parts.len() - k..].join("\\"));
        last = fill(tpl, &[("dir", &tail)]);
        if fits(&last) {
            return last;
        }
    }
    // even the last component is too long: the end gets cut as well (foot_link)
    last
}

/// Footer (`.nt .ft`): a quiet link left and one right. The left one is cut
/// to the room the right one leaves (at least `FOOT_GAP` between them), so
/// a long label never runs past the card.
fn footer(ui: &mut Ui, left: Option<Foot>, right: Option<Foot>, actions: &mut Vec<Action>) {
    if left.is_none() && right.is_none() {
        return;
    }
    let th = th();
    ui.add_space(10.0);
    let width = ui.available_width();
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::hover());
    let f = font(th.fs_small, W::Regular);
    // the label cut to `room` (icon included)
    let fit = |ui: &Ui, label: &FootText, room: f32| {
        let max_w = (room - FOOT_ICON - FOOT_ICON_GAP).max(0.0);
        let s = match label {
            FootText::Plain(s) => s.clone(),
            FootText::Path(tpl, dir) => fit_path(ui, tpl, dir, &f, max_w),
        };
        w::galley_trunc(ui, s, f.clone(), egui::Color32::PLACEHOLDER, max_w)
    };
    let mut right_w = 0.0;
    if let Some((ic, label, a)) = right {
        let g = fit(ui, &label, width);
        right_w = FOOT_ICON + FOOT_ICON_GAP + g.size().x;
        let rr = Rect::from_min_max(Pos2::new(r.right() - right_w, r.top()), r.max);
        if foot_link(ui, rr, ic, g).clicked() {
            actions.push(a);
        }
    }
    if let Some((ic, label, a)) = left {
        let room = if right_w > 0.0 { width - right_w - FOOT_GAP } else { width };
        let g = fit(ui, &label, room);
        let lr = Rect::from_min_size(r.min, Vec2::new(FOOT_ICON + FOOT_ICON_GAP + g.size().x, r.height()));
        if foot_link(ui, lr, ic, g).clicked() {
            actions.push(a);
        }
    }
}

/// One footer link in `rect` (icon plus the already cut text).
fn foot_link(ui: &mut Ui, rect: Rect, ic: char, g: std::sync::Arc<egui::Galley>) -> egui::Response {
    let th = th();
    let isz = FOOT_ICON;
    let resp = ui.interact(rect, ui.id().with(("foot", rect.left().to_bits())), Sense::click());
    let c = if resp.hovered() { th.text } else { th.muted };
    w::icon(ui.painter(), Pos2::new(rect.left() + isz / 2.0, rect.center().y), ic, isz, c);
    ui.painter().galley(Pos2::new(rect.left() + isz + FOOT_ICON_GAP, rect.center().y - g.size().y / 2.0), g, c);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn request_body(ui: &mut Ui, m: &Model, pid: &str, actions: &mut Vec<Action>) {
    let tx = t();
    who_row(ui, m, pid, tx.wants_friend, actions);
    ui.add_space(14.0);
    acts(
        ui,
        vec![
            (Btn::new(tx.accept).primary(), Action::AcceptRequest(pid.to_string())),
            (Btn::new(tx.decline), Action::DeclineRequest(pid.to_string())),
        ],
        actions,
    );
    footer(ui, None, Some((icons::EXTERNAL_LINK, FootText::Plain(fill(tx.open_app, &[])), Action::OpenApp(pid.to_string()))), actions);
}

/// Transfer line split for the big speed: ("1,12 von 1,8 GB", "41 MB/s", "noch 17 s").
pub fn progress_parts(tr: &Transfer) -> (String, Option<String>, Option<String>) {
    let tx = t();
    let Some(p) = &tr.progress else {
        return (String::new(), None, None);
    };
    let (a, b) = fmt::size_pair(p.done, p.total.max(1));
    let of = fill(tx.of, &[("a", &a), ("b", &b)]);
    if p.speed > 1.0 && p.done < p.total {
        let left = (p.total - p.done) as f64 / p.speed;
        (of, Some(fmt::speed(p.speed)), Some(fill(tx.left, &[("t", &fmt::duration(left))])))
    } else {
        (of, None, None)
    }
}

/// Second line of the file box: size, kind ("Video", "Programm") and, for a
/// saved friend, "Freund".
fn file_sub(m: &Model, tr: &Transfer, base: &str) -> String {
    let tx = t();
    let mut parts = vec![base.to_string()];
    if tr.files.len() == 1 && tr.folders.is_empty() {
        let name = &tr.files[0].name;
        let kind = if is_program(name) {
            tx.kind_program
        } else {
            match icons::for_file(name) {
                icons::FILE_ARCHIVE | icons::PACKAGE => tx.kind_archive,
                icons::FILE_VIDEO => tx.kind_video,
                icons::FILE_AUDIO => tx.kind_audio,
                icons::IMAGE => tx.kind_image,
                icons::FILE_TEXT => tx.kind_doc,
                _ => "",
            }
        };
        if !kind.is_empty() {
            parts.push(kind.to_string());
        }
    }
    if m.contact(&tr.peer).is_some_and(|c| c.kind == ContactKind::Friend) {
        parts.push(tx.rel_friend.to_string());
    }
    parts.join(" · ")
}

/// Bar with the block tip plus the big speed (same as the history card).
fn progress_block(ui: &mut Ui, tr: &Transfer) {
    let th = th();
    let width = ui.available_width();
    let frac = tr.progress.as_ref().map(|p| p.done as f32 / p.total.max(1) as f32).unwrap_or(0.0);
    let (pr, _) = ui.allocate_exact_size(Vec2::new(width, th.pbar_h), Sense::hover());
    w::progress(ui.painter(), Rect::from_min_size(pr.min, Vec2::new(width - th.pbar_tip / 2.0, th.pbar_h)), frac);
    let (_, speed, left) = progress_parts(tr);
    let Some(gs) = speed.map(|s| w::galley(ui, s, font(th.fs_speed, W::Head), th.accent)) else { return };
    ui.add_space(6.0);
    let gl = left.map(|s| w::galley(ui, s, font(th.fs_small, W::Regular), th.muted));
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, w::line_h(th.fs_speed)), Sense::hover());
    w::baseline_pair(ui.painter(), r, gs, gl);
}

/// Outgoing transfer (started from the tray popup): "To Finn", the file,
/// waiting or progress with Cancel, then "sent" or what went wrong.
fn out_body(ui: &mut Ui, m: &Model, tr: &Transfer, actions: &mut Vec<Action>) {
    let th = th();
    let tx = t();
    who_row(ui, m, &tr.peer, tx.to_name, actions);
    ui.add_space(12.0);
    let (file_ic, name, sub) = what(tr);
    let open_app = || (icons::EXTERNAL_LINK, FootText::Plain(fill(tx.open_app, &[])), Action::OpenApp(tr.peer.clone()));
    match out_phase(Some(tr)) {
        Phase::Ask => {
            let line = if tr.status == Status::Preparing { format!("{} …", tx.preparing) } else { format!("{sub} · {}", tx.waiting_for_them) };
            file_line(ui, file_ic, th.accent, &name, &line);
            ui.add_space(14.0);
            acts(ui, vec![(Btn::new(tx.cancel).icon(icons::X), Action::Cancel(tr.id))], actions);
            footer(ui, None, Some(open_app()), actions);
        }
        Phase::Progress => {
            let of = progress_parts(tr).0;
            file_line(ui, file_ic, th.accent, &name, if of.is_empty() { &sub } else { &of });
            ui.add_space(14.0);
            progress_block(ui, tr);
            ui.add_space(14.0);
            acts(ui, vec![(Btn::new(tx.cancel).icon(icons::X), Action::Cancel(tr.id))], actions);
        }
        Phase::Done => {
            file_line(ui, icons::CHECK, th.accent, &name, &format!("{sub} · {}", tx.sent));
            footer(ui, None, Some(open_app()), actions);
        }
        Phase::Ended | Phase::Gone => {
            let msg = match &tr.status {
                Status::Declined => fill(tx.declined_by_them, &[("name", &m.name_of(&tr.peer))]),
                Status::Failed { reason } => format!("{} · {reason}", tx.toast_failed),
                _ => tx.toast_canceled.to_string(),
            };
            file_line(ui, file_ic, th.muted, &name, &msg);
        }
    }
}

fn offer_body(ui: &mut Ui, m: &Model, tr: &Transfer, actions: &mut Vec<Action>) {
    let th = th();
    let tx = t();
    let ph = phase(Some(tr));
    let tpl = if ph == Phase::Ask { tx.wants_send } else { tx.from_name };
    who_row(ui, m, &tr.peer, tpl, actions);
    ui.add_space(12.0);
    let (file_ic, name, sub) = what(tr);
    let pname = m.name_of(&tr.peer);
    let friend = m.contact(&tr.peer).is_some_and(|c| c.kind == ContactKind::Friend);
    let is_new = m.contact(&tr.peer).is_some_and(|c| c.kind == ContactKind::New);
    let open_app = || (icons::EXTERNAL_LINK, FootText::Plain(fill(tx.open_app, &[])), Action::OpenApp(tr.peer.clone()));
    let block = || (icons::BAN, FootText::Plain(tx.block.to_string()), Action::Block(tr.peer.clone()));
    match ph {
        Phase::Ask => {
            let threat = scanbox::vt_threat(tr);
            let decline_first = scanbox::decline_first(m, tr);
            let ic_col = if threat {
                th.bad
            } else if decline_first {
                th.warn
            } else {
                th.accent
            };
            file_line(ui, file_ic, ic_col, &name, &file_sub(m, tr, &sub));
            if let Some(s) = scanbox::offer(m, tr) {
                ui.add_space(10.0);
                scanbox::show(ui, &s);
            }
            ui.add_space(14.0);
            let unchecked = (icons::SKIP_FORWARD, FootText::Plain(tx.accept_unchecked.to_string()), Action::AcceptUnchecked(tr.id));
            if threat {
                // the light button is the safe way out; accepting stays a quiet link
                acts(
                    ui,
                    vec![
                        (Btn::new(tx.decline).kind(Kind::Light), Action::Decline(tr.id)),
                        (Btn::new(tx.block).icon(icons::BAN).kind(Kind::Danger), Action::Block(tr.peer.clone())),
                    ],
                    actions,
                );
                footer(ui, Some((icons::SKIP_FORWARD, FootText::Plain(tx.accept_anyway.to_string()), Action::Accept(tr.id))), None, actions);
            } else if decline_first {
                acts(
                    ui,
                    vec![
                        (Btn::new(tx.accept_check), Action::Accept(tr.id)),
                        (Btn::new(tx.decline).kind(Kind::Light), Action::Decline(tr.id)),
                    ],
                    actions,
                );
                footer(ui, tr.scan_on.then(|| unchecked.clone()), Some(block()), actions);
            } else {
                acts(
                    ui,
                    vec![(Btn::new(tx.accept).primary(), Action::Accept(tr.id)), (Btn::new(tx.decline), Action::Decline(tr.id))],
                    actions,
                );
                if friend {
                    let lands = FootText::Path(tx.lands_in, short_dir(&m.download_dir));
                    footer(ui, Some((icons::FOLDER, lands, Action::OpenFolder(m.download_dir.clone()))), Some(open_app()), actions);
                } else {
                    footer(ui, tr.scan_on.then(|| unchecked.clone()), Some(block()), actions);
                }
            }
        }
        Phase::Progress if tr.status == Status::Verifying && tr.scan_on => {
            let size = fmt::size(tr.total_size());
            file_line(ui, file_ic, th.accent, &name, &format!("{size} · {}", tx.downloaded));
            ui.add_space(10.0);
            scanbox::show(ui, &scanbox::running(tr));
            ui.add_space(14.0);
            acts(ui, vec![(Btn::new(tx.skip_scan).icon(icons::SKIP_FORWARD), Action::SkipScan(tr.id))], actions);
        }
        Phase::Progress => {
            let line = if tr.status == Status::Verifying {
                format!("{} …", tx.verifying)
            } else {
                let of = progress_parts(tr).0;
                if of.is_empty() { sub.clone() } else { of }
            };
            file_line(ui, file_ic, th.accent, &name, &line);
            ui.add_space(14.0);
            progress_block(ui, tr);
            ui.add_space(14.0);
            acts(ui, vec![(Btn::new(tx.cancel).icon(icons::X), Action::Cancel(tr.id))], actions);
        }
        Phase::Done => {
            let kept = tr
                .files
                .iter()
                .any(|f| matches!(f.fate, None | Some(Fate::Blocked)) && f.path.is_some() && f.scan.as_ref().is_some_and(|s| s.is_threat()));
            let quarantined = tr.status == Status::Quarantined;
            let deleted = quarantined && !kept && tr.files.iter().any(|f| matches!(f.fate, Some(Fate::Deleted) | Some(Fate::Gone)));
            let shown = tr.shown_path();
            let dir = shown.as_deref().and_then(|p| p.parent()).map(short_dir).unwrap_or_default();
            let sub = if tr.files.len() > 1 && !tr.single_folder() {
                fill(tx.received_n, &[("n", &tr.files.len().to_string())])
            } else {
                fill(tx.saved_in, &[("dir", &dir)])
            };
            let (ic, col, line_sub) = if kept {
                (icons::FILE_X, th.bad, tx.quarantined.to_string())
            } else if deleted {
                (icons::FILE_X, th.muted, tx.res_deleted.to_string())
            } else {
                (icons::CHECK, th.accent, sub)
            };
            file_line(ui, ic, col, &name, &line_sub);
            if let Some(s) = scanbox::result(tr, false) {
                ui.add_space(10.0);
                scanbox::show(ui, &s);
            }
            if kept {
                ui.add_space(14.0);
                acts(
                    ui,
                    vec![
                        (Btn::new(tx.delete).icon(icons::TRASH).kind(Kind::Danger), Action::DeleteKept(tr.id)),
                        (Btn::new(&fill(tx.block_name, &[("name", &pname)])), Action::Block(tr.peer.clone())),
                    ],
                    actions,
                );
            } else if !deleted {
                if let Some(p) = shown {
                    ui.add_space(14.0);
                    let mut b = vec![(Btn::new(tx.show_in_folder).icon(icons::FOLDER_OPEN).primary(), Action::ShowInFolder(p.clone()))];
                    let save = fill(tx.save_name, &[("name", &pname)]);
                    if is_new {
                        b.push((Btn::new(&save).icon(icons::USER_PLUS), Action::SaveContact(tr.peer.clone())));
                    } else if (tr.files.len() == 1 && tr.folders.is_empty() || tr.single_folder()) && !quarantined {
                        b.push((Btn::new(tx.open), Action::OpenFile(p)));
                    }
                    acts(ui, b, actions);
                }
            }
        }
        Phase::Ended | Phase::Gone => {
            let msg = match &tr.status {
                Status::Failed { reason } => format!("{} · {reason}", tx.toast_failed),
                _ => tx.toast_canceled.to_string(),
            };
            file_line(ui, file_ic, th.muted, &name, &msg);
        }
    }
    let _ = alpha;
}
