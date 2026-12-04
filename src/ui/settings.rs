//! Settings as a full view: navigation on the left (back, sections), the
//! chosen section on the right, centered with a maximum width.

use super::app::{HuckApp, View};
use super::icons;
use super::logo::{self, Art};
use super::sidebar::paint_mask;
use super::theme::{font, th, W};
use super::w::{self, Btn, Kind};
use egui::{Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use std::time::{Duration, Instant};
use huck::i18n::{fill, t, Lang};
use huck::scan::{vt, KeyState, ScanWhen};
use huck::sys;
use huck::update::{Fail, Phase};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    General,
    Code,
    Scan,
    Downloads,
    Updates,
    About,
}

impl Page {
    pub const ALL: [Page; 6] = [Page::General, Page::Code, Page::Scan, Page::Downloads, Page::Updates, Page::About];

    fn icon(self) -> char {
        match self {
            Page::General => icons::USER,
            Page::Code => icons::KEY_ROUND,
            Page::Scan => icons::SHIELD_CHECK,
            Page::Downloads => icons::DOWNLOAD,
            Page::Updates => icons::ARROW_UP_CIRCLE,
            Page::About => icons::INFO,
        }
    }

    fn label(self) -> String {
        let tx = t();
        match self {
            Page::General => tx.set_general.into(),
            Page::Code => tx.set_code.into(),
            Page::Scan => tx.scan_title.into(),
            Page::Downloads => tx.set_downloads.into(),
            Page::Updates => tx.set_updates.into(),
            Page::About => fill(tx.set_about, &[]),
        }
    }
}

// ------------------------------------------------------------------ layout helpers

fn text_block(ui: &mut Ui, text: &str, size: f32, w8: W, color: Color32, width: f32) {
    let g = w::galley_wrap(ui, text, font(size, w8), color, width);
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, g.size().y), Sense::hover());
    w::draw_galley(ui.painter(), r.min, g);
}

/// Caps label above a group, then a bordered card. `add` gets the inner width.
fn group<R>(ui: &mut Ui, width: f32, label: &str, add: impl FnOnce(&mut Ui, f32) -> R) -> R {
    let th = th();
    if !label.is_empty() {
        let g = w::caps(ui, label, th.muted);
        let (r, _) = ui.allocate_exact_size(Vec2::new(width, g.size().y), Sense::hover());
        w::draw_galley(ui.painter(), Pos2::new(r.left() + 2.0, r.top()), g);
        ui.add_space(10.0);
    }
    egui::Frame::new()
        .fill(th.s2)
        .stroke(Stroke::new(1.0, th.line))
        .corner_radius(th.r_set)
        .inner_margin(egui::Margin::symmetric(18, 0))
        .show(ui, |ui| {
            let inner = width - 36.0;
            ui.set_width(inner);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            add(ui, inner)
        })
        .inner
}

fn separator(ui: &mut Ui, width: f32) {
    let (sep, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().hline(sep.x_range(), sep.center().y, Stroke::new(1.0, th().line));
}

/// One row in a group: title and description left, a control right.
/// Rows after the first get a separator line above.
#[allow(clippy::too_many_arguments)]
fn row(ui: &mut Ui, width: f32, first: bool, title: &str, desc: &str, control_w: f32, control_h: f32, control: impl FnOnce(&mut Ui)) {
    let th = th();
    if !first {
        separator(ui, width);
    }
    ui.add_space(14.0);
    let tw = width - control_w - if control_w > 0.0 { 16.0 } else { 0.0 };
    let g1 = w::galley_wrap(ui, title, font(th.fs_body, W::Semibold), th.text, tw);
    let g2 = (!desc.is_empty()).then(|| w::galley_wrap(ui, desc, font(th.fs_small, W::Regular), th.muted, tw));
    let text_h = g1.size().y + g2.as_ref().map_or(0.0, |g| 3.0 + g.size().y);
    let h = text_h.max(control_h);
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, h), Sense::hover());
    let ty = r.top() + (h - text_h) / 2.0;
    let h1 = g1.size().y;
    w::draw_galley(ui.painter(), Pos2::new(r.left(), ty), g1);
    if let Some(g2) = g2 {
        w::draw_galley(ui.painter(), Pos2::new(r.left(), ty + h1 + 3.0), g2);
    }
    if control_w > 0.0 {
        let cr = Rect::from_min_max(Pos2::new(r.right() - control_w, r.center().y - control_h / 2.0), Pos2::new(r.right(), r.center().y + control_h / 2.0));
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(cr).layout(egui::Layout::right_to_left(egui::Align::Center)));
        cui.spacing_mut().item_spacing.x = 6.0;
        control(&mut cui);
    }
    ui.add_space(14.0);
}

/// Status line with a leading icon (key check, update errors).
fn status_line(ui: &mut Ui, width: f32, ic: Option<char>, msg: &str, col: Color32) {
    let th = th();
    let iw = th.icon_small + 6.0;
    let g = w::galley_wrap(ui, msg, font(th.fs_small, W::Regular), col, width - iw);
    let gh = g.size().y;
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, gh.max(16.0)), Sense::hover());
    if let Some(ic) = ic {
        let c = Pos2::new(r.left() + th.icon_small / 2.0, r.top() + 8.0);
        if ic == icons::LOADER {
            let tm = ui.ctx().input(|i| i.time) as f32;
            w::icon_rotated(ui.painter(), c, ic, th.icon_small, col, tm * 5.0);
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        } else {
            w::icon(ui.painter(), c, ic, th.icon_small, col);
        }
    }
    w::draw_galley(ui.painter(), Pos2::new(r.left() + iw, r.top() + 8.0 - gh.min(16.0) / 2.0), g);
}

/// Release notes as written on GitHub: `#` headings, `-`/`*` bullets, text.
fn notes(ui: &mut Ui, text: &str, width: f32) {
    let th = th();
    let mut first = true;
    for line in text.lines().map(str::trim_end).take(40) {
        let l = line.trim_start();
        if l.is_empty() {
            if !first {
                ui.add_space(6.0);
            }
            continue;
        }
        if !first {
            ui.add_space(4.0);
        }
        first = false;
        if let Some(h) = l.strip_prefix('#') {
            ui.add_space(4.0);
            text_block(ui, h.trim_start_matches('#').trim(), th.fs_ui, W::Semibold, th.text, width);
        } else if let Some(b) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            let indent = 16.0;
            let g = w::galley_wrap(ui, b.replace("**", ""), font(th.fs_ui, W::Regular), th.muted, width - indent);
            let gh = g.size().y;
            let (r, _) = ui.allocate_exact_size(Vec2::new(width, gh), Sense::hover());
            ui.painter().circle_filled(Pos2::new(r.left() + 5.0, r.top() + th.fs_ui * 0.62), 2.0, th.muted);
            w::draw_galley(ui.painter(), Pos2::new(r.left() + indent, r.top()), g);
        } else {
            text_block(ui, &l.replace("**", ""), th.fs_ui, W::Regular, th.muted, width);
        }
    }
}

/// App tile (updates, about).
pub fn logo(p: &egui::Painter, r: Rect) {
    logo::paint(p, r.min, r.height(), Art::Icon, Color32::WHITE);
}

impl HuckApp {
    pub fn open_settings(&mut self, page: Option<super::settings::Page>) {
        if let Some(p) = page {
            self.set_page = p;
        }
        self.view = View::Settings;
        self.menu_open = false;
        self.name_draft = self.m.settings.display_name.clone();
        self.vt_draft = self.eng.vt_key();
        self.vt_reveal = false;
    }

    pub fn close_settings(&mut self) {
        self.view = View::Main;
    }

    /// The whole window body: navigation column plus content panel.
    pub fn settings_view(&mut self, ui: &mut Ui, body: Rect) {
        let th = th();
        let nav = Rect::from_min_max(body.min, Pos2::new(body.left() + th.set_nav_w, body.bottom()));
        let content = Rect::from_min_max(Pos2::new(nav.right() + th.pad, body.top()), body.max);
        // two panels like the main view: navigation where the friends are, the page where the history is
        ui.painter().rect(nav, th.r_panel, th.s1, Stroke::new(1.0, th.line), StrokeKind::Inside);
        self.settings_nav(ui, nav);
        ui.painter().rect(content, th.r_panel, th.s1, Stroke::new(1.0, th.line), StrokeKind::Inside);
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(content).id_salt(("set-page", self.set_page as u8)));
        cui.set_clip_rect(content.shrink(1.0));
        self.settings_page(&mut cui, content);
    }

    fn nav_item(&mut self, ui: &mut Ui, r: Rect, ic: char, label: &str, selected: bool, idx: usize) -> bool {
        let th = th();
        let resp = ui.interact(r, ui.id().with(("nav", idx)), Sense::click());
        let hovered = resp.hovered() || self.shot_hover == Some(idx);
        if selected {
            ui.painter().rect_filled(r, th.r_item, th.s2);
        } else if hovered {
            ui.painter().rect_filled(r, th.r_item, th.hover);
        }
        let col = if selected || hovered { th.text } else { th.muted };
        let ic_col = if selected { th.accent } else { col };
        w::icon(ui.painter(), Pos2::new(r.left() + 12.0 + 8.0, r.center().y), ic, 16.0, ic_col);
        let g = w::galley_trunc(ui, label, font(th.fs_body, if selected { W::Semibold } else { W::Regular }), col, r.width() - 48.0);
        w::text_at(ui, r.left() + 12.0 + 16.0 + 11.0, r.center().y, g);
        if resp.has_focus() {
            w::focus_ring(ui.painter(), r, th.r_item);
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    }

    fn settings_nav(&mut self, ui: &mut Ui, nav: Rect) {
        let th = th();
        let tx = t();
        let x0 = nav.left() + 8.0;
        let x1 = nav.right() - 8.0;
        let mut y = nav.top() + 10.0;
        // back (Escape does the same)
        let back = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(x1 - x0, th.nav_item_h));
        if self.nav_item(ui, back, icons::ARROW_LEFT, tx.back, false, 100) {
            self.close_settings();
        }
        y = back.bottom() + 20.0;
        let g = w::caps(ui, tx.settings, th.muted);
        let gh = g.size().y;
        w::draw_galley(ui.painter(), Pos2::new(x0 + 10.0, y), g);
        y += gh + 10.0;
        let update = self.up.available();
        for (i, page) in Page::ALL.into_iter().enumerate() {
            let r = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(x1 - x0, th.nav_item_h));
            if self.nav_item(ui, r, page.icon(), &page.label(), self.set_page == page, i) {
                self.set_page = page;
            }
            if page == Page::Updates && update {
                ui.painter().circle_filled(Pos2::new(r.right() - 14.0, r.center().y), 3.5, th.accent);
            }
            y = r.bottom() + th.nav_gap;
        }
        // version at the bottom
        let g = w::galley(ui, fill(tx.up_version, &[("v", &self.eng.version().to_string())]), font(th.fs_small, W::Regular), th.muted);
        let gh = g.size().y;
        w::draw_galley(ui.painter(), Pos2::new(x0 + 10.0, nav.bottom() - 14.0 - gh), g);
    }

    fn settings_page(&mut self, ui: &mut Ui, content: Rect) {
        let th = th();
        let tx = t();
        let width = th.set_w.min(content.width() - 64.0);
        let pad = ((content.width() - width) / 2.0).floor();
        let page = self.set_page;
        let mut s = self.m.settings.clone();
        let mut changed = false;
        egui::ScrollArea::vertical()
            .id_salt(("settings-scroll", page as u8))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        ui.add_space(36.0);
                        if page != Page::About {
                            let sub = match page {
                                Page::General => fill(tx.set_general_sub, &[]),
                                Page::Code => tx.set_code_sub.to_string(),
                                Page::Scan => tx.scan_sub.to_string(),
                                Page::Downloads => tx.download_dir_sub.to_string(),
                                Page::Updates => fill(tx.set_updates_sub, &[]),
                                Page::About => String::new(),
                            };
                            text_block(ui, &page.label(), th.fs_page, W::Head, th.text, width);
                            ui.add_space(8.0);
                            text_block(ui, &sub, th.fs_ui + 0.5, W::Regular, th.muted, width);
                            ui.add_space(28.0);
                        }
                        match page {
                            Page::General => self.page_general(ui, width, &mut s, &mut changed),
                            Page::Code => self.page_code(ui, width, &mut s, &mut changed),
                            Page::Scan => self.page_scan(ui, width, &mut s, &mut changed),
                            Page::Downloads => self.page_downloads(ui, width),
                            Page::Updates => self.page_updates(ui, width, &mut s, &mut changed),
                            Page::About => self.page_about(ui, width),
                        }
                        ui.add_space(36.0);
                    });
                });
            });
        if changed {
            self.eng.set_settings(s);
        }
    }

    // ------------------------------------------------------------ pages

    fn page_general(&mut self, ui: &mut Ui, width: f32, s: &mut huck::model::Settings, changed: &mut bool) {
        let th = th();
        let tx = t();
        group(ui, width, tx.profile, |ui, inner| {
            let field_w = (inner * 0.45).clamp(180.0, 260.0);
            let mut commit = None;
            row(ui, inner, true, tx.display_name, tx.display_name_sub, field_w, th.input_h, |ui| {
                let r = w::input(ui, &mut self.name_draft, tx.display_name, field_w, None, false);
                let done = r.lost_focus() || (r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                if done {
                    commit = Some(self.name_draft.trim().chars().take(40).collect::<String>());
                }
            });
            if let Some(clean) = commit {
                if !clean.is_empty() && clean != s.display_name {
                    s.display_name = clean;
                    *changed = true;
                }
            }
            // language names stay in their own language
            let opts = ["English", "Deutsch"];
            let mut sel = match s.language {
                Lang::En => 0,
                Lang::De => 1,
            };
            let seg_w = w::segment_width(ui, &opts);
            row(ui, inner, false, tx.language, tx.language_sub, seg_w, 30.0, |ui| {
                if w::segment(ui, &opts, &mut sel) {
                    *changed = true;
                }
            });
            s.language = if sel == 1 { Lang::De } else { Lang::En };
            if *changed {
                // the whole window switches right away, not only after the service answers
                huck::i18n::set_lang(s.language);
            }
        });
        ui.add_space(28.0);
        group(ui, width, tx.system_title, |ui, inner| {
            let allowed = sys::autostart_allowed();
            let desc = if allowed { fill(tx.autostart_sub, &[]) } else { format!("{} {}", fill(tx.autostart_sub, &[]), tx.autostart_dev) };
            let mut on = s.autostart;
            row(ui, inner, true, tx.autostart, &desc, th.switch_w, th.switch_h, |ui| {
                if w::switch(ui, &mut on, true).changed() {
                    *changed = true;
                }
            });
            if on != s.autostart {
                // the service writes the autostart entry when it applies the settings
                s.autostart = on;
            }
        });
    }

    fn page_code(&mut self, ui: &mut Ui, width: f32, s: &mut huck::model::Settings, changed: &mut bool) {
        let th = th();
        let tx = t();
        let ctx = ui.ctx().clone();
        group(ui, width, tx.your_code, |ui, inner| {
            ui.add_space(16.0);
            text_block(ui, tx.your_code_sub, th.fs_small, W::Regular, th.muted, inner);
            ui.add_space(12.0);
            // the code itself: always dots, only "Copy" puts it in the clipboard
            let (box_r, _) = ui.allocate_exact_size(Vec2::new(inner, 52.0), Sense::hover());
            ui.painter().rect(box_r, th.r_card, th.bg, Stroke::new(1.0, th.line), StrokeKind::Inside);
            paint_mask(ui.painter(), box_r.left() + 16.0, box_r.center().y, th.code_dot, th.muted);
            let copied = self.just_copied();
            let b = if copied { Btn::new(tx.copied).icon(icons::CHECK).small() } else { Btn::new(tx.copy).icon(icons::COPY).small() };
            let bw = b.natural_width(ui);
            let br = Rect::from_min_size(Pos2::new(box_r.right() - 12.0 - bw, box_r.center().y - th.btn_sm_h / 2.0), Vec2::new(bw, th.btn_sm_h));
            if b.show_at(ui, br, ui.id().with("copy2")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.copy_code(&ctx);
            }
            ui.add_space(16.0);
            let armed = self.renew_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(4));
            let renewed = self.renewed_at.is_some_and(|t| t.elapsed() < Duration::from_secs(3));
            let rb = if renewed {
                Btn::new(tx.renewed).icon(icons::CHECK).small()
            } else if armed {
                Btn::new(tx.renew_confirm).icon(icons::REFRESH).small().kind(Kind::Danger)
            } else {
                Btn::new(tx.renew).icon(icons::REFRESH).small()
            };
            let rw = rb.natural_width(ui);
            row(ui, inner, false, tx.renew_title, tx.renew_sub, rw, th.btn_sm_h, |ui| {
                if rb.show(ui).clicked() && !renewed {
                    if armed {
                        self.eng.renew_code();
                        self.renew_armed = None;
                        self.renewed_at = Some(Instant::now());
                        ctx.request_repaint_after(Duration::from_millis(3100));
                    } else {
                        self.renew_armed = Some(Instant::now());
                    }
                }
            });
            let mut allow = s.allow_requests;
            row(ui, inner, false, tx.allow_title, tx.allow_sub, th.switch_w, th.switch_h, |ui| {
                if w::switch(ui, &mut allow, true).changed() {
                    *changed = true;
                }
            });
            s.allow_requests = allow;
        });
        ui.add_space(28.0);
        group(ui, width, tx.blocked_title, |ui, inner| {
            let blocked = self.m.blocked.clone();
            if blocked.is_empty() {
                ui.add_space(16.0);
                text_block(ui, tx.blocked_none, th.fs_ui, W::Regular, th.muted, inner);
                ui.add_space(16.0);
            }
            for (i, b) in blocked.iter().enumerate() {
                let ub = Btn::new(tx.unblock).small();
                let uw = ub.natural_width(ui);
                ui.push_id(("blocked", &b.id), |ui| {
                    row(ui, inner, i == 0, &b.name, "", uw, th.btn_sm_h, |ui| {
                        if ub.show(ui).clicked() {
                            self.eng.unblock(&b.id);
                        }
                    });
                });
            }
        });
    }

    fn page_scan(&mut self, ui: &mut Ui, width: f32, s: &mut huck::model::Settings, changed: &mut bool) {
        let th = th();
        let tx = t();
        group(ui, width, tx.grp_checks, |ui, inner| {
            let opts = [tx.when_new, tx.when_always, tx.when_never];
            let mut sel = match s.scan_when {
                ScanWhen::OnlyNew => 0,
                ScanWhen::Always => 1,
                ScanWhen::Never => 2,
            };
            let seg_w = w::segment_width(ui, &opts);
            row(ui, inner, true, tx.when_title, tx.when_sub, seg_w, 30.0, |ui| {
                if w::segment(ui, &opts, &mut sel) {
                    *changed = true;
                }
            });
            s.scan_when = [ScanWhen::OnlyNew, ScanWhen::Always, ScanWhen::Never][sel];
            let mut def = s.defender;
            let def_desc = if self.m.defender_found { tx.def_sub.to_string() } else { format!("{} {}", tx.def_sub, tx.def_missing) };
            row(ui, inner, false, tx.def_title, &def_desc, th.switch_w, th.switch_h, |ui| {
                if w::switch(ui, &mut def, true).changed() {
                    *changed = true;
                }
            });
            s.defender = def;
        });
        ui.add_space(28.0);
        group(ui, width, tx.grp_vt, |ui, inner| {
            ui.add_space(14.0);
            text_block(ui, tx.vt_title, th.fs_body, W::Semibold, th.text, inner);
            ui.add_space(3.0);
            text_block(ui, tx.vt_sub, th.fs_small, W::Regular, th.muted, inner);
            ui.add_space(12.0);
            let get = Btn::new(tx.vt_get).icon(icons::EXTERNAL_LINK).height(th.input_h);
            let get_w = get.natural_width(ui);
            let mut commit = None;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let r = w::input_tips(ui, &mut self.vt_draft, tx.vt_hint, inner - get_w - 8.0, Some(&mut self.vt_reveal), true, (tx.show_key, tx.hide_key));
                let clean: String = self.vt_draft.chars().filter(|c| !c.is_whitespace()).collect();
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (r.changed() && vt::key_shape_ok(&clean)) || r.lost_focus() || enter {
                    commit = Some(clean);
                }
                if get.show(ui).on_hover_text(vt::KEY_PAGE).clicked() {
                    sys::open_url(vt::KEY_PAGE);
                }
            });
            if let Some(k) = commit {
                if (k.is_empty() || vt::key_shape_ok(&k)) && k != self.eng.vt_key() {
                    self.eng.set_vt_key(&k);
                }
            }
            let draft: String = self.vt_draft.chars().filter(|c| !c.is_whitespace()).collect();
            let shape_bad = !draft.is_empty() && !vt::key_shape_ok(&draft);
            let (ic, msg, col): (Option<char>, String, Color32) = if shape_bad {
                (Some(icons::ALERT), tx.key_shape.to_string(), th.warn)
            } else {
                match &self.m.vt_key {
                    KeyState::Missing => (None, String::new(), th.muted),
                    KeyState::Saved => (Some(icons::CHECK), tx.key_saved.to_string(), th.muted),
                    KeyState::Checking => (Some(icons::LOADER), tx.key_checking.to_string(), th.muted),
                    KeyState::Ok => (Some(icons::CHECK), tx.key_ok.to_string(), th.safe),
                    KeyState::Bad => (Some(icons::ALERT), tx.key_bad.to_string(), th.bad),
                    KeyState::Busy => (Some(icons::ALERT), tx.key_busy.to_string(), th.warn),
                    KeyState::Offline(_) => (Some(icons::ALERT), tx.key_offline.to_string(), th.warn),
                    KeyState::StoreFailed => (Some(icons::ALERT), tx.key_store_failed.to_string(), th.bad),
                }
            };
            if !msg.is_empty() {
                ui.add_space(10.0);
                status_line(ui, inner, ic, &msg, col);
            }
            ui.add_space(14.0);
            let mut up = s.vt_upload;
            row(ui, inner, false, tx.up_title, tx.up_sub, th.switch_w, th.switch_h, |ui| {
                if w::switch(ui, &mut up, true).changed() {
                    *changed = true;
                }
            });
            s.vt_upload = up;
        });
    }

    fn page_downloads(&mut self, ui: &mut Ui, width: f32) {
        let th = th();
        let tx = t();
        let ctx = ui.ctx().clone();
        group(ui, width, "", |ui, inner| {
            let path = self.m.download_dir.display().to_string();
            let ch = Btn::new(tx.change).small();
            let cw = ch.natural_width(ui) + 6.0 + th.btn_sm_h;
            row(ui, inner, true, tx.download_dir, &path, cw, th.btn_sm_h, |ui| {
                if ch.show(ui).clicked() {
                    self.pick_folder(&ctx);
                }
                if w::tile(ui, icons::FOLDER_OPEN, th.btn_sm_h, th.s2, th.muted, true, tx.open_downloads).clicked() {
                    let _ = std::fs::create_dir_all(&self.m.download_dir);
                    sys::open_path(&self.m.download_dir);
                }
            });
        });
    }

    fn page_updates(&mut self, ui: &mut Ui, width: f32, s: &mut huck::model::Settings, changed: &mut bool) {
        let th = th();
        let tx = t();
        let st = self.up.clone();
        let cur = self.eng.version().to_string();
        let rel = st.release.clone();
        group(ui, width, "", |ui, inner| {
            ui.add_space(18.0);
            // logo, headline, status; action button on the right
            let title = match &rel {
                Some(r) => fill(tx.up_available, &[("v", &r.version.to_string())]),
                None => fill(tx.up_version, &[("v", &cur)]),
            };
            let (line, line_col, line_ic): (String, Color32, Option<char>) = match &st.phase {
                Phase::Checking => (tx.up_checking.into(), th.muted, Some(icons::LOADER)),
                Phase::Downloading { done, total } => {
                    let p = if *total > 0 { done * 100 / total } else { 0 };
                    (fill(tx.up_downloading, &[("p", &p.to_string())]), th.muted, Some(icons::LOADER))
                }
                Phase::Verifying => (tx.up_verifying.into(), th.muted, Some(icons::LOADER)),
                Phase::Restart => (fill(tx.up_restarting, &[]), th.muted, Some(icons::LOADER)),
                Phase::Failed(f) => {
                    let m = match f {
                        Fail::Unsigned => fill(tx.up_fail_unsigned, &[]),
                        Fail::BadSignature => fill(tx.up_fail_sig, &[]),
                        Fail::Download => fill(tx.up_fail_download, &[]),
                        Fail::Replace => fill(tx.up_fail_replace, &[]),
                        Fail::Restart => fill(tx.up_fail_restart, &[]),
                    };
                    (m, th.bad, Some(icons::ALERT))
                }
                _ if rel.is_some() => (fill(tx.up_available_sub, &[("cur", &cur)]), th.muted, None),
                _ if st.manual_failed => (tx.up_offline.into(), th.warn, None),
                Phase::UpToDate => {
                    let when = st.checked.map(|c| c.format("%H:%M").to_string()).unwrap_or_default();
                    (format!("{} {}", tx.up_latest, fill(tx.up_checked, &[("t", &when)])), th.muted, None)
                }
                _ => (tx.up_never.into(), th.muted, None),
            };
            let busy = matches!(st.phase, Phase::Checking | Phase::Downloading { .. } | Phase::Verifying | Phase::Restart);
            let btn = match (&rel, &st.phase) {
                (Some(_), Phase::Failed(_)) => Btn::new(tx.up_retry).icon(icons::REFRESH).primary(),
                (Some(_), _) => Btn::new(tx.up_now).icon(icons::DOWNLOAD).primary(),
                (None, _) => Btn::new(tx.up_check).icon(icons::REFRESH),
            }
            .enabled(!busy);
            let bw = btn.natural_width(ui);
            let logo_s = 40.0;
            let tx0 = logo_s + 14.0;
            let tw = inner - tx0 - bw - 16.0;
            let g1 = w::galley_wrap(ui, title, font(th.fs_h3, W::Head), th.text, tw);
            let iw = if line_ic.is_some() { th.icon_small + 6.0 } else { 0.0 };
            let g2 = w::galley_wrap(ui, line, font(th.fs_small, W::Regular), line_col, tw - iw);
            let progress = match st.phase {
                Phase::Downloading { done, total } if total > 0 => Some(done as f32 / total as f32),
                _ => None,
            };
            let text_h = g1.size().y + 4.0 + g2.size().y + if progress.is_some() { 10.0 + th.pbar_h } else { 0.0 };
            let h = text_h.max(logo_s);
            let (r, _) = ui.allocate_exact_size(Vec2::new(inner, h), Sense::hover());
            logo(ui.painter(), Rect::from_min_size(Pos2::new(r.left(), r.center().y - logo_s / 2.0), Vec2::splat(logo_s)));
            let mut y = r.top() + (h - text_h) / 2.0;
            let (h1, h2) = (g1.size().y, g2.size().y);
            w::draw_galley(ui.painter(), Pos2::new(r.left() + tx0, y), g1);
            y += h1 + 4.0;
            if let Some(ic) = line_ic {
                let c = Pos2::new(r.left() + tx0 + th.icon_small / 2.0, y + h2.min(16.0) / 2.0);
                if ic == icons::LOADER {
                    let tm = ui.ctx().input(|i| i.time) as f32;
                    w::icon_rotated(ui.painter(), c, ic, th.icon_small, line_col, tm * 5.0);
                    ui.ctx().request_repaint_after(Duration::from_millis(33));
                } else {
                    w::icon(ui.painter(), c, ic, th.icon_small, line_col);
                }
            }
            w::draw_galley(ui.painter(), Pos2::new(r.left() + tx0 + iw, y), g2);
            y += h2;
            if let Some(f) = progress {
                w::progress(ui.painter(), Rect::from_min_size(Pos2::new(r.left() + tx0, y + 10.0), Vec2::new(tw.min(th.pbar_w) - th.pbar_tip / 2.0, th.pbar_h)), f);
            }
            let br = Rect::from_min_size(Pos2::new(r.right() - bw, r.center().y - th.btn_h / 2.0), Vec2::new(bw, th.btn_h));
            let resp = btn.show_at(ui, br, ui.id().with("up-btn"));
            if !busy && resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                if rel.is_some() {
                    self.eng.update_install();
                } else {
                    self.eng.update_check();
                }
            }
            ui.add_space(18.0);
            if let Some(r) = &rel {
                if !r.notes.is_empty() {
                    separator(ui, inner);
                    ui.add_space(16.0);
                    text_block(ui, tx.up_notes, th.fs_body, W::Semibold, th.text, inner);
                    ui.add_space(8.0);
                    notes(ui, &r.notes, inner);
                    ui.add_space(18.0);
                }
            }
        });
        ui.add_space(28.0);
        group(ui, width, "", |ui, inner| {
            let mut on = s.auto_update;
            row(ui, inner, true, tx.up_auto, tx.up_auto_sub, th.switch_w, th.switch_h, |ui| {
                if w::switch(ui, &mut on, true).changed() {
                    *changed = true;
                }
            });
            if on != s.auto_update {
                s.auto_update = on;
                self.eng.update_set_auto(on);
            }
        });
    }

    fn page_about(&mut self, ui: &mut Ui, width: f32) {
        let th = th();
        let tx = t();
        // hero: mark, name, version, one sentence
        let logo_s = 56.0;
        let (r, _) = ui.allocate_exact_size(Vec2::new(width, logo_s), Sense::hover());
        logo(ui.painter(), Rect::from_min_size(r.min, Vec2::splat(logo_s)));
        let g2 = w::galley(ui, fill(tx.about_version, &[("v", &self.eng.version().to_string())]), font(th.fs_ui, W::Regular), th.muted);
        let word_h = 21.0;
        let h2 = g2.size().y;
        let y = r.center().y - (word_h + 8.0 + h2) / 2.0;
        logo::paint(ui.painter(), Pos2::new(r.left() + logo_s + 18.0, y), word_h, Art::Wordmark, Color32::WHITE);
        w::draw_galley(ui.painter(), Pos2::new(r.left() + logo_s + 18.0, y + word_h + 8.0), g2);
        ui.add_space(18.0);
        text_block(ui, tx.about_sub, th.fs_ui, W::Regular, th.muted, width);
        ui.add_space(28.0);
        group(ui, width, "", |ui, inner| {
            let dir = self.eng.data_dir().to_path_buf();
            let ob = Btn::new(tx.open_folder).icon(icons::FOLDER_OPEN).small();
            let ow = ob.natural_width(ui);
            row(ui, inner, true, tx.about_data, &dir.display().to_string(), ow, th.btn_sm_h, |ui| {
                if ob.show(ui).clicked() {
                    sys::open_path(&dir);
                }
            });
            row(ui, inner, false, tx.about_credits, tx.about_credits_text, 0.0, 0.0, |_| {});
        });
    }
}
