//! Files dropped anywhere on the main window. With a friend selected they go
//! straight to them; otherwise they wait here ("staged") until the user picks
//! a friend: a card in the content area lists them (remove one, cancel all)
//! next to the friends to choose from, online first. Without friends it shows
//! the two ways to add one; the files stay until there is someone to send to.
//! While files are dragged over the window a cover over the whole content area
//! says what will happen.

use super::app::{HuckApp, View};
use super::icons;
use super::theme::{alpha, font, th, W};
use super::w::{self, Btn};
use egui::{Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use huck::fmt;
use huck::i18n::{fill, t};
use huck::model::{Contact, ContactKind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

pub struct Staged {
    pub path: PathBuf,
    pub name: String,
    pub dir: bool,
    /// Files and bytes; `None` while a folder is still being counted.
    pub stats: Option<(u64, u64)>,
}

/// A finished folder count: path, files, bytes.
type Counted = (PathBuf, u64, u64);

#[derive(Default)]
pub struct Stage {
    pub items: Vec<Staged>,
    counted: Option<(Sender<Counted>, Receiver<Counted>)>,
}

/// Files and bytes below a folder, without following links or junctions.
fn count(dir: &Path) -> (u64, u64) {
    let (mut n, mut b) = (0u64, 0u64);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(m) = std::fs::symlink_metadata(e.path()) else { continue };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                stack.push(e.path());
            } else if m.is_file() {
                n += 1;
                b += m.len();
            }
        }
    }
    (n, b)
}

impl Stage {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn add(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        for p in paths {
            if self.items.iter().any(|s| s.path == p) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
            if meta.file_type().is_symlink() {
                continue;
            }
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.to_string_lossy().to_string());
            if meta.is_dir() {
                let (tx, _) = self.counted.get_or_insert_with(channel);
                let tx = tx.clone();
                let (p2, ctx) = (p.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let (n, b) = count(&p2);
                    let _ = tx.send((p2, n, b));
                    ctx.request_repaint();
                });
                self.items.push(Staged { path: p, name, dir: true, stats: None });
            } else if meta.is_file() {
                self.items.push(Staged { path: p, name, dir: false, stats: Some((1, meta.len())) });
            }
        }
    }

    /// Folder counts that finished in the background.
    pub fn poll(&mut self) {
        let Some((_, rx)) = &self.counted else { return };
        while let Ok((p, n, b)) = rx.try_recv() {
            if let Some(s) = self.items.iter_mut().find(|s| s.path == p) {
                s.stats = Some((n, b));
            }
        }
    }

    pub fn take(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.items).into_iter().map(|s| s.path).collect()
    }

    /// Files and bytes so far, and whether a folder is still being counted.
    pub fn totals(&self) -> (u64, u64, bool) {
        self.items.iter().fold((0, 0, false), |(n, b, busy), s| match s.stats {
            Some((sn, sb)) => (n + sn, b + sb, busy),
            None => (n, b, true),
        })
    }
}

/// Offers reach friends, and people whose code we entered (their token goes along).
pub fn can_send(c: &Contact) -> bool {
    c.kind == ContactKind::Friend || (c.kind == ContactKind::Outgoing && c.token.is_some())
}

/// "24 files · 1.3 GB" (a folder or a whole transfer).
pub fn files_line(n: u64, bytes: u64) -> String {
    let tx = t();
    let files = if n == 1 { tx.one_file.to_string() } else { fill(tx.files_n, &[("n", &n.to_string())]) };
    format!("{files} · {}", fmt::size(bytes))
}

impl HuckApp {
    /// Files dropped on the window (or picked): straight to the selected
    /// friend, otherwise staged until one is picked.
    pub fn accept_drop(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if self.view == View::Settings {
            self.close_settings();
        }
        let target = self.sel.clone().filter(|p| self.m.contact(p).is_some());
        match target {
            Some(pid) if self.stage.is_empty() && !self.onboarding() => {
                super::link::trace(&format!("dnd send {} path(s) to the selected friend", paths.len()));
                self.eng.send_files(&pid, paths);
            }
            _ => {
                super::link::trace(&format!("dnd staged {} path(s)", paths.len()));
                self.stage.add(ctx, paths);
            }
        }
    }

    /// Send what is staged to `pid` and show them.
    pub fn send_staged(&mut self, pid: &str) {
        let paths = self.stage.take();
        super::link::trace(&format!("dnd send {} staged path(s)", paths.len()));
        self.eng.send_files(pid, paths);
        self.select(pid);
    }

    /// Cover over the content area while files are dragged over the window.
    pub fn drop_cover(&self, ctx: &egui::Context, body: Rect) {
        let th = th();
        let tx = t();
        let target = self
            .sel
            .clone()
            .filter(|p| self.m.contact(p).is_some() && self.stage.is_empty() && !self.onboarding());
        let label = match &target {
            Some(pid) => fill(tx.drop_to, &[("name", &self.m.name_of(pid))]),
            None => tx.drop_then_pick.to_string(),
        };
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop-cover")));
        p.rect_filled(body, th.r_panel, th.drop_scrim);
        w::dashed_rrect(&p, body.shrink(1.0), th.r_panel, Stroke::new(1.5, th.accent));
        let c = body.center();
        let tile = Rect::from_center_size(Pos2::new(c.x, c.y - 30.0), Vec2::splat(56.0));
        p.rect_filled(tile, th.r_tile + 4.0, th.accent);
        w::icon(&p, tile.center(), icons::UPLOAD, 24.0, th.on_accent);
        let g = p.layout_no_wrap(label, font(th.fs_page, W::Head), th.text);
        let gw = g.size().x;
        p.galley(Pos2::new(c.x - gw / 2.0, tile.bottom() + 18.0), g, th.text);
    }

    /// The staged files and who to send them to, centered in the content area.
    pub fn staged_view(&mut self, ui: &mut Ui, area: Rect) {
        let th = th();
        let tx = t();
        let ctx = ui.ctx().clone();
        let (n, bytes, busy) = self.stage.totals();
        let title = if busy {
            format!("{} · {}", if n == 1 { tx.one_file.to_string() } else { fill(tx.files_n, &[("n", &n.to_string())]) }, tx.counting)
        } else if n == 1 {
            fill(tx.ready_one, &[("size", &fmt::size(bytes))])
        } else {
            fill(tx.ready_n, &[("n", &n.to_string()), ("size", &fmt::size(bytes))])
        };
        // friends to pick: online first, then by name; anyone saved can receive
        let mut friends: Vec<Contact> = self.m.contacts.iter().filter(|c| can_send(c)).cloned().collect();
        friends.sort_by_key(|c| (!self.m.online(&c.id), c.kind != ContactKind::Friend, c.name.to_lowercase()));

        let card_w = th.stage_w.min(area.width() - 48.0);
        let inner_w = card_w - 36.0;
        let row_h = 44.0;
        let lab_h = w::line_h(th.fs_tiny);
        let head_h = 38.0;
        // rows that fit: files and friends share what is left
        let fixed = 18.0 + head_h + 12.0 + 18.0 + 1.0 + 16.0 + lab_h + 10.0 + 18.0;
        let avail_rows = ((area.height() - 32.0 - fixed) / row_h).floor().max(2.0) as usize;
        let want_files = self.stage.items.len();
        let want_friends = if friends.is_empty() { 2 } else { friends.len() };
        let mut files_rows = want_files.min(4);
        let mut friend_rows = want_friends.min(4);
        while files_rows + friend_rows > avail_rows && (files_rows > 1 || friend_rows > 1) {
            if files_rows >= friend_rows && files_rows > 1 {
                files_rows -= 1;
            } else if friend_rows > 1 {
                friend_rows -= 1;
            } else {
                files_rows -= 1;
            }
        }
        let empty_h = 4.0 + th.btn_h;
        let lower_h = if friends.is_empty() { empty_h } else { friend_rows as f32 * row_h };
        let card_h = fixed + files_rows as f32 * row_h + lower_h;
        let top = (area.center().y - card_h / 2.0).max(area.top() + 16.0);
        let card = Rect::from_min_size(Pos2::new(area.center().x - card_w / 2.0, top), Vec2::new(card_w, card_h));
        ui.painter().rect(card, th.r_set, th.s2, Stroke::new(1.0, th.line), StrokeKind::Inside);
        let x0 = card.left() + 18.0;
        let mut y = card.top() + 18.0;

        // ---- head: tile, "2 files ready · 1.4 GB", cancel
        let tile = Rect::from_min_size(Pos2::new(x0, y + 1.0), Vec2::splat(36.0));
        ui.painter().rect_filled(tile, th.r_tile, th.s1);
        w::icon(ui.painter(), tile.center(), icons::UPLOAD, th.icon, th.accent);
        let cancel = Btn::new(tx.cancel).icon(icons::X).small();
        let cw = cancel.natural_width(ui);
        let cr = Rect::from_min_size(Pos2::new(card.right() - 18.0 - cw, y + (head_h - th.btn_sm_h) / 2.0), Vec2::new(cw, th.btn_sm_h));
        let g = w::galley_trunc(ui, title, font(th.fs_title, W::Head), th.text, cr.left() - 12.0 - tile.right() - 12.0);
        w::text_at(ui, tile.right() + 12.0, y + head_h / 2.0, g);
        if cancel.show_at(ui, cr, ui.id().with("stage-cancel")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            self.stage.items.clear();
            return;
        }
        y += head_h + 12.0;

        // ---- staged files
        let list = Rect::from_min_size(Pos2::new(card.left() + 8.0, y), Vec2::new(card_w - 16.0, files_rows as f32 * row_h));
        let mut remove = None;
        {
            let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(list).id_salt("stage-files"));
            lui.set_clip_rect(list);
            egui::ScrollArea::vertical().id_salt("stage-files-scroll").auto_shrink([false, false]).show(&mut lui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                for (i, s) in self.stage.items.iter().enumerate() {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(list.width(), row_h), Sense::hover());
                    let ft = Rect::from_min_size(Pos2::new(r.left() + 10.0, r.center().y - 15.0), Vec2::splat(30.0));
                    ui.painter().rect_filled(ft, th.r_small, th.s1);
                    let ic = if s.dir { icons::FOLDER } else { icons::for_file(&s.name) };
                    w::icon(ui.painter(), ft.center(), ic, th.icon_small + 1.0, th.muted);
                    let sub = match s.stats {
                        Some((n, b)) if s.dir => files_line(n, b),
                        Some((_, b)) => fmt::size(b),
                        None => tx.counting.to_string(),
                    };
                    let xr = Rect::from_center_size(Pos2::new(r.right() - 10.0 - 13.0, r.center().y), Vec2::splat(26.0));
                    let tw = xr.left() - 8.0 - (ft.right() + 10.0);
                    let g1 = w::galley_trunc(ui, &s.name, font(th.fs_ui, W::Semibold), th.text, tw);
                    let g2 = w::galley_trunc(ui, sub, font(th.fs_small, W::Regular), th.muted, tw);
                    let (h1, h2) = (g1.size().y, g2.size().y);
                    let ty = r.center().y - (h1 + 1.0 + h2) / 2.0;
                    w::draw_galley(ui.painter(), Pos2::new(ft.right() + 10.0, ty), g1);
                    w::draw_galley(ui.painter(), Pos2::new(ft.right() + 10.0, ty + h1 + 1.0), g2);
                    let resp = ui.interact(xr, ui.id().with(("stage-x", i)), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(xr, th.r_small, th.s3);
                    }
                    w::icon(ui.painter(), xr.center(), icons::X, 14.0, if resp.hovered() { th.text } else { th.muted });
                    if resp.on_hover_text(tx.remove_file).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        remove = Some(i);
                    }
                }
            });
        }
        if let Some(i) = remove {
            self.stage.items.remove(i);
            return;
        }
        y = list.bottom() + 18.0;
        ui.painter().hline(card.left() + 18.0..=card.right() - 18.0, y, Stroke::new(1.0, th.line));
        y += 1.0 + 16.0;

        // ---- who: friends to pick, or how to add one
        let label = if friends.is_empty() { tx.add_first } else { tx.pick_to_send };
        let g = w::caps(ui, label, th.muted);
        w::draw_in_line(ui.painter(), x0, y, lab_h, g);
        y += lab_h + 10.0;
        if friends.is_empty() {
            let gap = 8.0;
            let bw = (inner_w - gap) / 2.0;
            let copied = self.just_copied();
            let (ic, label) = if copied { (icons::CHECK, tx.copied) } else { (icons::COPY, tx.copy_code) };
            let b1 = Rect::from_min_size(Pos2::new(x0, y + 4.0), Vec2::new(bw, th.btn_h));
            let b2 = Rect::from_min_size(Pos2::new(x0 + bw + gap, y + 4.0), Vec2::new(bw, th.btn_h));
            if Btn::new(label).icon(ic).show_at(ui, b1, ui.id().with("stage-copy")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.copy_code(&ctx);
            }
            if Btn::new(tx.choice_paste).icon(icons::CLIPBOARD_PASTE).show_at(ui, b2, ui.id().with("stage-paste")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                self.open_add_with_clipboard();
            }
            return;
        }
        let list = Rect::from_min_size(Pos2::new(card.left() + 8.0, y), Vec2::new(card_w - 16.0, friend_rows as f32 * row_h));
        let mut pick = None;
        let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(list).id_salt("stage-friends"));
        lui.set_clip_rect(list);
        egui::ScrollArea::vertical().id_salt("stage-friends-scroll").auto_shrink([false, false]).show(&mut lui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            for c in &friends {
                // 40 px row plus a 4 px gap: hover fills never touch
                let (outer, _) = ui.allocate_exact_size(Vec2::new(list.width(), row_h), Sense::hover());
                let r = Rect::from_min_size(outer.min, Vec2::new(outer.width(), row_h - th.item_gap));
                let resp = ui.interact(r, ui.id().with(("stage-pick", &c.id)), Sense::click());
                let hovered = resp.hovered() || self.shot_row_hover.as_deref() == Some(c.id.as_str());
                if hovered {
                    ui.painter().rect_filled(r, th.r_item, th.s3);
                }
                let online = self.m.online(&c.id);
                let offline_friend = c.kind == ContactKind::Friend && !online;
                let ring = if hovered { th.s3 } else { th.s2 };
                w::avatar(ui.painter(), Pos2::new(r.left() + 10.0 + 15.0, r.center().y), 30.0, &c.name, w::avatar_color(&c.id), online, offline_friend, ring);
                let col = if offline_friend { alpha(th.text, th.offline_alpha) } else { th.text };
                let send_g = w::galley(ui, tx.send_to_btn, font(th.fs_small, W::Button), th.accent);
                let sw = send_g.size().x;
                let g = w::galley_trunc(ui, &c.name, font(th.fs_body, W::Regular), col, r.width() - 51.0 - sw - 24.0);
                w::text_at(ui, r.left() + 10.0 + 30.0 + 11.0, r.center().y, g);
                if hovered {
                    w::icon(ui.painter(), Pos2::new(r.right() - 12.0 - 7.0, r.center().y), icons::SEND, 14.0, th.accent);
                    w::text_at(ui, r.right() - 12.0 - 14.0 - 6.0 - sw, r.center().y, send_g);
                }
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    pick = Some(c.id.clone());
                }
            }
        });
        if let Some(pid) = pick {
            self.send_staged(&pid);
        }
    }
}
