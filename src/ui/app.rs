//! Main window: state, frame loop, title bar, layout, add-friend dialog,
//! service events (show, notices), hide-to-tray, notifications glue.

use super::notify::{Action, NKind, Notifier};
use super::theme::{alpha, font, th, W};
use super::w::{self, Btn};
use super::settings::Page;
use super::link::Link;
use super::logo::{self, Art};
use super::{icons, shot, win, Signals, UiOptions};
use egui::{Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};
use huck::brand;
use huck::i18n::{fill, t};
use huck::ipc::UiStatus;
use huck::model::{AddStatus, Model, Notice};
use huck::sys;
use huck::update;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Main,
    Settings,
}

pub struct HuckApp {
    /// The service (or sample data in --shot mode).
    pub eng: Link,
    pub m: Model,
    pub sel: Option<String>,
    pub view: View,
    pub add_open: bool,
    pub add_code: String,
    pub add_reveal: bool,
    pub search_open: bool,
    pub search: String,
    pub search_focus: bool,
    pub copied_at: Option<Instant>,
    pub renew_armed: Option<Instant>,
    pub renewed_at: Option<Instant>,
    pub menu_open: bool,
    pub name_draft: String,
    /// VirusTotal key field in the settings, and its eye.
    pub vt_draft: String,
    pub vt_reveal: bool,
    /// Section shown in the settings view.
    pub set_page: Page,
    /// Updater state, snapshot per frame.
    pub up: update::State,
    /// Screenshot mode: paint this settings nav item as hovered (spacing check).
    pub shot_hover: Option<usize>,
    /// Screenshot mode: paint this contact row as hovered (spacing check).
    pub shot_row_hover: Option<String>,
    /// Screenshot mode: paint the cover shown while files are dragged over.
    pub shot_drag: bool,
    pub notifier: Notifier,
    /// Tray popup while it is open (or sliding away).
    pub popup: Option<super::popup::Popup>,
    /// Sent from the popup: its notification follows once the popup is gone.
    pub pending_out: Option<super::popup::PendingOut>,
    pub signals: Arc<Signals>,
    pub shot: Option<shot::Shot>,
    pub hidden: bool,
    quitting: bool,
    main_focused: bool,
    start_visible: bool,
    /// The main window viewport exists (created on first show, then only hidden).
    main_created: bool,
    pub unread: HashMap<String, usize>,
    /// Last status sent to the service.
    last_status: Option<UiStatus>,
    pub pick_rx: Option<Receiver<Vec<PathBuf>>>,
    /// Dropped or picked files waiting for a friend.
    pub stage: super::stage::Stage,
    pub folder_rx: Option<Receiver<Option<PathBuf>>>,
    pub frame: u64,
    main_hwnd: Option<win::HWND>,
    /// `HUCK_TEST_DROP`: drag files onto our own main window (testhooks only).
    #[cfg(feature = "testhooks")]
    droptest: Option<super::dndtest::DropTest>,
}

impl HuckApp {
    pub fn new(cc: &eframe::CreationContext<'_>, eng: Link, opts: UiOptions, signals: Arc<Signals>) -> Self {
        super::link::trace("app-new");
        super::theme::install_fonts(&cc.egui_ctx);
        super::theme::style(&cc.egui_ctx);

        // The root viewport is the main window only in --shot mode; normally it
        // is an invisible host and the main window is a child viewport.
        let mut main_hwnd = None;
        use raw_window_handle::HasWindowHandle;
        if let Ok(h) = cc.window_handle() {
            if let raw_window_handle::RawWindowHandle::Win32(wh) = h.as_raw() {
                let hwnd = win::HWND(wh.hwnd.get() as _);
                if opts.shot.is_some() {
                    win::window_attribs(hwnd);
                    main_hwnd = Some(hwnd);
                } else {
                    win::make_noactivate_topmost(hwnd, true);
                }
            }
        }

        let ctx = cc.egui_ctx.clone();
        eng.set_repaint(move || ctx.request_repaint());
        let up = eng.update_state();
        let shot = opts.shot.as_deref().map(shot::Shot::parse);

        let m = eng.snapshot();
        let unread = eng.unread();
        let sel = m
            .contacts
            .iter()
            .find(|c| m.online(&c.id))
            .or(m.contacts.first())
            .map(|c| c.id.clone());
        let name_draft = m.settings.display_name.clone();
        let mut app = Self {
            eng,
            m,
            sel,
            view: View::Main,
            add_open: false,
            add_code: String::new(),
            add_reveal: false,
            search_open: false,
            search: String::new(),
            search_focus: false,
            copied_at: None,
            renew_armed: None,
            renewed_at: None,
            menu_open: false,
            name_draft,
            vt_draft: String::new(),
            vt_reveal: false,
            set_page: Page::General,
            up,
            shot_hover: None,
            shot_row_hover: None,
            shot_drag: false,
            notifier: Notifier::default(),
            popup: None,
            pending_out: None,
            signals,
            shot,
            hidden: opts.minimized,
            quitting: false,
            main_focused: false,
            start_visible: !opts.minimized,
            main_created: false,
            unread,
            last_status: None,
            pick_rx: None,
            stage: super::stage::Stage::default(),
            folder_rx: None,
            frame: 0,
            main_hwnd,
            #[cfg(feature = "testhooks")]
            droptest: super::dndtest::DropTest::from_env(),
        };
        app.vt_draft = app.eng.vt_key();
        if let Some(v) = app.shot.as_ref().map(|s| s.view) {
            shot::setup(&mut app, v);
        }
        app
    }

    // ------------------------------------------------------------ window state

    /// Viewport of the main window: a child viewport normally, the root in --shot mode.
    pub fn main_vid(&self) -> egui::ViewportId {
        if self.shot.is_some() {
            egui::ViewportId::ROOT
        } else {
            egui::ViewportId::from_hash_of("huck-main")
        }
    }

    pub fn show_window(&mut self, ctx: &egui::Context) {
        let id = self.main_vid();
        ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
        self.hidden = false;
        self.eng.refresh_presence();
        ctx.request_repaint();
    }

    pub fn hide_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd_to(self.main_vid(), egui::ViewportCommand::Visible(false));
        self.hidden = true;
        self.menu_open = false;
    }

    fn quit(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
    }

    pub fn select(&mut self, pid: &str) {
        self.sel = Some(pid.to_string());
        self.view = View::Main;
        self.menu_open = false;
        self.unread.remove(pid);
        self.eng.mark_read(pid);
    }

    pub fn copy_code(&mut self, ctx: &egui::Context) {
        // the code only ever goes to the clipboard, never on screen
        ctx.copy_text(self.eng.my_code());
        self.copied_at = Some(Instant::now());
        ctx.request_repaint_after(Duration::from_millis(2100));
    }

    pub fn just_copied(&self) -> bool {
        self.copied_at.is_some_and(|t| t.elapsed() < Duration::from_secs(2))
    }

    pub fn pick_files(&mut self, ctx: &egui::Context) {
        if self.pick_rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let files = rfd::FileDialog::new().pick_files().unwrap_or_default();
            let _ = tx.send(files);
            ctx.request_repaint();
        });
        self.pick_rx = Some(rx);
    }

    pub fn pick_folder(&mut self, ctx: &egui::Context) {
        if self.folder_rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let start = self.m.download_dir.clone();
        std::thread::spawn(move || {
            let dir = rfd::FileDialog::new().set_directory(&start).pick_folder();
            let _ = tx.send(dir);
            ctx.request_repaint();
        });
        self.folder_rx = Some(rx);
    }

    fn poll_dialogs(&mut self) {
        self.stage.poll();
        if let Some(rx) = &self.pick_rx {
            if let Ok(files) = rx.try_recv() {
                self.pick_rx = None;
                if let Some(pid) = self.sel.clone() {
                    self.eng.send_files(&pid, files);
                }
            }
        }
        if let Some(rx) = &self.folder_rx {
            if let Ok(dir) = rx.try_recv() {
                self.folder_rx = None;
                if let Some(d) = dir {
                    let mut s = self.m.settings.clone();
                    s.download_dir = Some(d);
                    self.eng.set_settings(s);
                }
            }
        }
    }

    /// Contact whose history is on screen in the focused window (its new files are read).
    fn looking_at(&self) -> Option<String> {
        let looking = self.main_focused && !self.hidden && self.view == View::Main;
        self.sel.clone().filter(|_| looking)
    }

    /// Tell the service what is on screen whenever that changes; it ends this
    /// process once the window is closed and no notification is left.
    fn report_status(&mut self) {
        let st = UiStatus {
            idle: self.hidden
                && self.popup.is_none()
                && self.pending_out.is_none()
                && self.notifier.is_empty()
                && self.pick_rx.is_none()
                && self.folder_rx.is_none(),
            window: !self.hidden,
            popup: self.popup.is_some(),
            looking: self.looking_at(),
            ev_seen: self.eng.ev_seen(),
        };
        if self.last_status.as_ref() != Some(&st) {
            self.eng.status(st.clone());
            self.last_status = Some(st);
        }
    }

    fn handle_notices(&mut self, focused: bool, notices: Vec<Notice>) {
        for n in notices {
            match n {
                Notice::Offer(tid) => {
                    let peer = self.m.transfer(tid).map(|t| t.peer.clone());
                    let in_view = focused && !self.hidden && self.view == View::Main && self.sel == peer;
                    if !in_view {
                        self.notifier.push(NKind::Offer(tid));
                    }
                }
                Notice::Request(pid) => {
                    if !focused || self.hidden {
                        self.notifier.push(NKind::Request(pid));
                    }
                }
            }
        }
    }

    pub fn run_action(&mut self, ctx: &egui::Context, a: Action) {
        match a {
            Action::Accept(tid) => self.eng.decide(tid, true),
            Action::AcceptUnchecked(tid) => self.eng.accept_unchecked(tid),
            Action::Decline(tid) => self.eng.decide(tid, false),
            Action::Cancel(tid) => self.eng.cancel(tid),
            Action::SkipScan(tid) => self.eng.skip_scan(tid),
            Action::DeleteKept(tid) => self.eng.delete_kept(tid),
            Action::Block(pid) => self.eng.block(&pid),
            Action::SaveContact(pid) => self.eng.save_contact(&pid),
            Action::AcceptRequest(pid) => {
                self.eng.accept_request(&pid);
                self.sel = Some(pid);
            }
            Action::DeclineRequest(pid) => self.eng.decline_request(&pid),
            Action::OpenApp(pid) => {
                self.select(&pid);
                self.show_window(ctx);
            }
            Action::ShowInFolder(p) => sys::show_in_folder(&p),
            Action::OpenFile(p) => sys::open_path(&p),
            Action::OpenFolder(p) => {
                let _ = std::fs::create_dir_all(&p);
                sys::open_path(&p);
            }
            Action::Dismiss => {}
        }
    }

    // ------------------------------------------------------------ chrome

    fn title_bar(&mut self, ui: &mut Ui, bar: Rect) {
        let th = th();
        let ctx = ui.ctx().clone();
        let drag = ui.interact(bar, ui.id().with("tb-drag"), Sense::click_and_drag());
        if drag.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            let max = ctx.input(|i| i.viewport().maximized).unwrap_or(false);
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
        }
        // mark + wordmark
        let cy = bar.center().y;
        let mark = logo::paint(ui.painter(), Pos2::new(bar.left() + 14.0, cy - th.logo_mark / 2.0), th.logo_mark, Art::Mark, Color32::WHITE);
        logo::paint(ui.painter(), Pos2::new(mark.right() + 9.0, cy - th.logo_word / 2.0 - 0.5), th.logo_word, Art::Wordmark, Color32::WHITE);

        // window buttons, right to left: close, maximize, minimize, settings
        let tx = t();
        let mut x = bar.right() - 4.0;
        let buttons: [(char, &str, u8); 4] = [
            (icons::X, tx.close, 0),
            (icons::SQUARE, tx.maximize, 1),
            (icons::MINUS, tx.minimize, 2),
            (icons::SETTINGS, tx.settings, 3),
        ];
        let onboarding = self.onboarding();
        for (ic, tip, idx) in buttons {
            if idx == 3 && onboarding {
                continue;
            }
            if idx == 3 {
                x -= 6.0;
            }
            x -= th.winbtn_w;
            let r = Rect::from_min_size(Pos2::new(x, cy - th.winbtn_h / 2.0), Vec2::new(th.winbtn_w, th.winbtn_h));
            let resp = ui.interact(r, ui.id().with(("wb", idx)), Sense::click());
            let hovered = resp.hovered();
            let active_settings = idx == 3 && self.view == View::Settings;
            if hovered {
                let fill = if idx == 0 { th.close_hover } else { th.s2 };
                ui.painter().rect_filled(r, th.r_btn, fill);
            } else if active_settings {
                ui.painter().rect_filled(r, th.r_btn, th.s1);
            }
            let col = if hovered && idx == 0 {
                th.close_hover_text
            } else if hovered || active_settings {
                th.text
            } else {
                th.muted
            };
            let size = if idx == 1 { 13.0 } else { 16.0 };
            w::icon(ui.painter(), r.center(), ic, size, col);
            if resp.on_hover_text(tip).clicked() {
                match idx {
                    0 => self.hide_window(&ctx),
                    1 => {
                        let max = ctx.input(|i| i.viewport().maximized).unwrap_or(false);
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                    }
                    2 => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                    _ => {
                        if self.view == View::Settings {
                            self.close_settings();
                        } else {
                            self.open_settings(None);
                        }
                    }
                }
            }
        }
        // a newer version: a quiet pill left of the window buttons, no popup
        if let Some(rel) = self.up.release.clone().filter(|_| self.up.available()) {
            let label = tx.up_badge;
            let g = w::galley(ui, label, font(th.fs_small, W::Button), th.text);
            let pw = 10.0 + 8.0 + 7.0 + g.size().x + 12.0;
            let pr = Rect::from_center_size(Pos2::new(x - 10.0 - pw / 2.0, cy), Vec2::new(pw, 28.0));
            let resp = ui.interact(pr, ui.id().with("up-pill"), Sense::click());
            let fill = if resp.hovered() { th.s3 } else { th.s2 };
            ui.painter().rect(pr, th.r_btn, fill, Stroke::new(1.0, th.line), StrokeKind::Inside);
            w::tilted_block(ui.painter(), Pos2::new(pr.left() + 10.0 + 4.0, cy), 8.0, 18f32.to_radians(), th.accent);
            w::text_at(ui, pr.left() + 10.0 + 8.0 + 7.0, cy, g);
            let tip = fill_tip(tx.up_badge_tip, &rel.version.to_string());
            if resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.open_settings(Some(Page::Updates));
            }
        }
    }

    /// Resize handles along the edges of the frameless window.
    fn resize_edges(&self, ui: &mut Ui, full: Rect) {
        use egui::viewport::ResizeDirection as D;
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().maximized).unwrap_or(false) {
            return;
        }
        let e = 5.0;
        let zones = [
            (Rect::from_min_max(full.min, Pos2::new(full.left() + e, full.top() + e)), D::NorthWest, egui::CursorIcon::ResizeNwSe),
            (Rect::from_min_max(Pos2::new(full.right() - e, full.top()), Pos2::new(full.right(), full.top() + e)), D::NorthEast, egui::CursorIcon::ResizeNeSw),
            (Rect::from_min_max(Pos2::new(full.left(), full.bottom() - e), Pos2::new(full.left() + e, full.bottom())), D::SouthWest, egui::CursorIcon::ResizeNeSw),
            (Rect::from_min_max(Pos2::new(full.right() - e, full.bottom() - e), full.max), D::SouthEast, egui::CursorIcon::ResizeNwSe),
            (Rect::from_min_max(Pos2::new(full.left() + e, full.top()), Pos2::new(full.right() - e, full.top() + e)), D::North, egui::CursorIcon::ResizeVertical),
            (Rect::from_min_max(Pos2::new(full.left() + e, full.bottom() - e), Pos2::new(full.right() - e, full.bottom())), D::South, egui::CursorIcon::ResizeVertical),
            (Rect::from_min_max(Pos2::new(full.left(), full.top() + e), Pos2::new(full.left() + e, full.bottom() - e)), D::West, egui::CursorIcon::ResizeHorizontal),
            (Rect::from_min_max(Pos2::new(full.right() - e, full.top() + e), Pos2::new(full.right(), full.bottom() - e)), D::East, egui::CursorIcon::ResizeHorizontal),
        ];
        for (i, (r, dir, cursor)) in zones.into_iter().enumerate() {
            let resp = ui.interact(r, ui.id().with(("rz", i)), Sense::drag());
            if resp.hovered() {
                ctx.set_cursor_icon(cursor);
            }
            if resp.drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
    }

    // ------------------------------------------------------------ dialog

    pub fn open_add(&mut self) {
        self.add_open = true;
        self.add_code.clear();
        self.add_reveal = false;
        self.eng.clear_add_status();
    }

    /// "Paste code": the dialog, with a code from the clipboard already in it.
    pub fn open_add_with_clipboard(&mut self) {
        self.open_add();
        if let Some(clip) = sys::clipboard_text().map(|s| s.trim().to_string()) {
            if clip.starts_with(huck::code::PREFIX) && clip != self.eng.my_code() {
                self.add_code = clip;
            }
        }
    }

    fn add_dialog(&mut self, ctx: &egui::Context) {
        let th = th();
        let tx = t();
        let screen = ctx.content_rect();
        let mut close = false;
        egui::Area::new(egui::Id::new("add-scrim"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(r, 0.0, th.scrim);
                if resp.clicked() {
                    close = true;
                }
            });
        let status = self.m.add_status.clone();
        egui::Area::new(egui::Id::new("add-dialog"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(th.s1)
                    .stroke(Stroke::new(1.0, th.line))
                    .corner_radius(th.r_dialog)
                    .inner_margin(22)
                    .show(ui, |ui| {
                        let inner_w = th.dialog_w - 44.0;
                        ui.set_width(inner_w);
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        let g = w::galley(ui, tx.add_friend, font(th.fs_title, W::Head), th.text);
                        let (r, _) = ui.allocate_exact_size(Vec2::new(inner_w, g.size().y), Sense::hover());
                        w::draw_galley(ui.painter(), r.min, g);
                        ui.add_space(6.0);
                        let g = w::galley_wrap(ui, fill(tx.add_sub, &[]), font(th.fs_small, W::Regular), th.muted, inner_w);
                        let (r, _) = ui.allocate_exact_size(g.size(), Sense::hover());
                        w::draw_galley(ui.painter(), r.min, g);
                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let paste_w = Btn::new(tx.paste).icon(icons::CLIPBOARD_PASTE).height(th.input_h).natural_width(ui);
                            let resp = w::input(ui, &mut self.add_code, tx.add_hint, inner_w - paste_w - 8.0, Some(&mut self.add_reveal), true);
                            if self.frame < 3 || resp.gained_focus() {
                                resp.request_focus();
                            }
                            if resp.changed() {
                                self.eng.clear_add_status();
                            }
                            if Btn::new(tx.paste).icon(icons::CLIPBOARD_PASTE).height(th.input_h).show(ui).clicked() {
                                if let Some(s) = sys::clipboard_text() {
                                    self.add_code = s.trim().to_string();
                                    self.eng.clear_add_status();
                                }
                            }
                        });
                        let (msg, col) = match &status {
                            None => (String::new(), th.muted),
                            Some(AddStatus::Sending) => (tx.add_sending.to_string(), th.muted),
                            Some(AddStatus::Sent(n)) => (fill(tx.add_sent, &[("name", n)]), th.accent),
                            Some(AddStatus::Friends(n)) => (fill(tx.add_friends, &[("name", n)]), th.accent),
                            Some(AddStatus::Invalid) => (fill(tx.add_invalid, &[]), th.bad),
                            Some(AddStatus::OwnCode) => (tx.add_self.to_string(), th.bad),
                            Some(AddStatus::Failed) => (tx.add_failed.to_string(), th.warn),
                        };
                        if !msg.is_empty() {
                            ui.add_space(10.0);
                            let g = w::galley_wrap(ui, msg, font(th.fs_small, W::Regular), col, inner_w);
                            let (r, _) = ui.allocate_exact_size(g.size(), Sense::hover());
                            w::draw_galley(ui.painter(), r.min, g);
                        }
                        ui.add_space(18.0);
                        let finished = matches!(status, Some(AddStatus::Sent(_)) | Some(AddStatus::Friends(_)));
                        let sending = matches!(status, Some(AddStatus::Sending));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if finished {
                                if Btn::new(tx.done).primary().show(ui).clicked() {
                                    close = true;
                                }
                            } else {
                                let can = !self.add_code.trim().is_empty() && !sending;
                                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                                if (Btn::new(tx.send_request).icon(icons::SEND).primary().enabled(can).show(ui).clicked() || enter) && can {
                                    let code = self.add_code.clone();
                                    self.eng.add_friend(&code);
                                }
                                if Btn::new(tx.cancel).show(ui).clicked() {
                                    close = true;
                                }
                            }
                        });
                    });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        if close {
            if let Some(AddStatus::Sent(_) | AddStatus::Friends(_)) = &self.m.add_status {
                // jump to the new contact
                if let Some(c) = self.m.contacts.iter().max_by_key(|c| c.added) {
                    let id = c.id.clone();
                    self.select(&id);
                }
            }
            self.add_open = false;
            self.add_code.clear();
            self.eng.clear_add_status();
        }
    }
}

impl eframe::App for HuckApp {
    fn clear_color(&self, _v: &egui::Visuals) -> [f32; 4] {
        th().window.to_normalized_gamma_f32()
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.signals.quit.swap(false, Ordering::SeqCst) {
            self.quit(ctx);
        }
        // the invisible host must never close on its own
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.shot.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.frame += 1;
        if self.frame == 1 {
            super::link::trace("first-pass");
        }
        let ctx = ui.ctx().clone();
        let mut notices = Vec::new();
        if self.shot.is_none() {
            let ev = self.eng.take_events();
            notices = ev.notices;
            self.m = self.eng.snapshot();
            huck::i18n::set_lang(self.m.settings.language);
            self.up = self.eng.update_state();
            self.unread = self.eng.unread();
            if ev.settings {
                self.open_settings(None);
            }
            if ev.show || ev.settings {
                if let Some(p) = self.popup.as_mut() {
                    p.close_for_app();
                }
                self.show_window(&ctx);
            }
            for tray in ev.popups {
                self.popup_click(&ctx, tray);
            }
        }
        let focused = self.main_focused;
        self.handle_notices(focused, notices);
        self.poll_dialogs();
        if let Some(sel) = self.sel.clone() {
            if focused && !self.hidden && self.view == View::Main {
                self.unread.remove(&sel);
            }
            if self.m.contact(&sel).is_none() && self.shot.is_none() {
                self.sel = None;
            }
        }
        if self.sel.is_none() && self.shot.is_none() && !self.m.contacts.is_empty() {
            // most recently active contact first
            let recent = self.m.history.iter().rev().map(|t| t.peer.clone()).find(|p| self.m.contact(p).is_some());
            self.sel = recent.or_else(|| self.m.contacts.first().map(|c| c.id.clone()));
        }

        if self.shot.is_some() {
            self.window_ui(ui);
            shot::step(self, &ctx);
            return;
        }

        // Main window as a child viewport. The root is an invisible 1x1 host that
        // is always "visible", so every pass runs inside the event loop and new
        // windows (notifications) can be created even while the main window is
        // hidden or minimized. A process started only for a notification never
        // creates the main window; once created it is only hidden.
        if !self.main_created {
            if self.hidden {
                self.after_window(&ctx);
                return;
            }
            self.main_created = true;
            self.start_visible = true;
        }
        let builder = egui::ViewportBuilder::default()
            .with_title(brand::APP_NAME)
            .with_app_id(brand::APP_NAME)
            .with_inner_size([1000.0, 640.0])
            .with_min_inner_size([760.0, 480.0])
            .with_decorations(false)
            .with_transparent(true)
            .with_drag_and_drop(true)
            .with_visible(self.start_visible)
            .with_icon(super::app_icon());
        let vid = self.main_vid();
        ctx.show_viewport_immediate(vid, builder, |ui, _| self.window_ui(ui));
        if self.main_hwnd.is_none() {
            if let Some(h) = win::find_own_window(brand::APP_NAME) {
                win::window_attribs(h);
                win::watch_paste(h);
                self.main_hwnd = Some(h);
            }
        }
        #[cfg(feature = "testhooks")]
        if let Some(dt) = self.droptest.as_mut().filter(|d| !d.popup) {
            let ready = !dt.want_friend || self.sel.as_deref().is_some_and(|p| self.m.is_friend(p));
            if dt.step(self.main_hwnd, ready) {
                ctx.request_repaint_after(Duration::from_millis(16));
            } else {
                self.droptest = None;
            }
        }

        self.after_window(&ctx);
    }
}

impl HuckApp {
    /// Notifications, timers and the status for the service (every pass).
    fn after_window(&mut self, ctx: &egui::Context) {
        self.popup_frame(ctx);
        #[cfg(feature = "testhooks")]
        if let Some(dt) = self.droptest.as_mut().filter(|d| d.popup) {
            if let Some((hwnd, ready)) = self.popup.as_ref().map(super::popup::Popup::test_target) {
                if dt.step(hwnd, ready) {
                    ctx.request_repaint_after(Duration::from_millis(16));
                } else {
                    self.droptest = None;
                }
            }
        }
        self.out_notes();
        let m = self.m.clone();
        let actions = self.notifier.show(ctx, &m);
        for a in actions {
            self.run_action(ctx, a);
        }
        if let Some(t0) = self.renew_armed {
            if t0.elapsed() > Duration::from_secs(4) {
                self.renew_armed = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(300));
            }
        }
        if self.shot.is_none() {
            self.report_status();
        }
    }
}

impl HuckApp {
    /// Everything inside the main window (child viewport, or root in --shot mode).
    fn window_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.main_focused = ctx.input(|i| i.viewport().focused).unwrap_or(false);
        if ctx.input(|i| i.viewport().close_requested()) && self.shot.is_none() {
            // closing the window only hides it; the app keeps running in the tray
            self.hide_window(&ctx);
        }
        let th = th();
        let full = ui.max_rect();
        if shot::is_notify(self) {
            shot::notify_view(self, ui, full);
            return;
        }
        if shot::is_popup(self) {
            shot::popup_view(self, ui, full);
            return;
        }
        ui.painter().rect_filled(full, 0.0, th.window);
        let bar = Rect::from_min_max(full.min, Pos2::new(full.right(), full.top() + th.titlebar_h));
        let body = Rect::from_min_max(
            Pos2::new(full.left() + th.pad, bar.bottom()),
            Pos2::new(full.right() - th.pad, full.bottom() - th.pad),
        );
        // Escape leaves the settings, unless it only ends editing a field
        let had_focus = ctx.memory(|m| m.focused().is_some());
        self.title_bar(ui, bar);
        if self.onboarding() {
            let mut oui = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt("onboard"));
            self.onboarding_view(&mut oui, body);
        } else if self.view == View::Settings {
            let mut sui = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt("settings"));
            self.settings_view(&mut sui, body);
            if !had_focus && !self.add_open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.close_settings();
            }
        } else {
            let side = Rect::from_min_max(body.min, Pos2::new(body.left() + th.sidebar_w, body.bottom()));
            let main = Rect::from_min_max(Pos2::new(side.right() + th.pad, body.top()), body.max);
            ui.painter().rect(side, th.r_panel, th.s1, Stroke::new(1.0, th.line), StrokeKind::Inside);
            ui.painter().rect(main, th.r_panel, th.s1, Stroke::new(1.0, th.line), StrokeKind::Inside);
            let mut sui = ui.new_child(egui::UiBuilder::new().max_rect(side).id_salt("side"));
            sui.set_clip_rect(side.shrink(1.0));
            // contents start inside the 1 px border, like the mockup's border-box panels
            self.sidebar(&mut sui, side.shrink(1.0));
            let mut mui = ui.new_child(egui::UiBuilder::new().max_rect(main).id_salt("main"));
            mui.set_clip_rect(main.shrink(1.0));
            self.main_pane(&mut mui, main.shrink(1.0));
        }
        self.resize_edges(ui, full);
        if self.add_open {
            self.add_dialog(&ctx);
        }
        // files dropped anywhere on the window: to the selected friend, or staged
        // Ctrl+V outside a text field: copied files (or a picture) like a drop,
        // a copied friend code opens "Paste code"
        if self.main_hwnd.is_some_and(win::take_paste) && !self.onboarding() && !self.add_open && !ctx.memory(|m| m.focused().is_some()) {
            let paths = sys::clipboard_paths();
            super::link::trace(&format!("paste {} path(s)", paths.len()));
            if !paths.is_empty() {
                self.accept_drop(&ctx, paths);
            } else if sys::clipboard_text().is_some_and(|c| c.trim().starts_with(huck::code::PREFIX)) {
                self.view = View::Main;
                self.open_add_with_clipboard();
            }
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        let hovered = ctx.input(|i| !i.raw.hovered_files.is_empty()) || self.shot_drag;
        if !dropped.is_empty() {
            super::link::trace(&format!("dnd dropped {} sel {:?} view {:?}", dropped.len(), self.sel, self.view));
            self.accept_drop(&ctx, dropped);
        } else if hovered {
            self.drop_cover(&ctx, body);
        }
        let _ = alpha;
    }
}

fn fill_tip(tpl: &str, v: &str) -> String {
    fill(tpl, &[("v", v)])
}
