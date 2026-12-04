//! Right panel: header of the selected person, history, drop zone.

use super::app::HuckApp;
use super::icons;
use super::logo::{self, Art};
use super::notify::{progress_parts, tag};
use super::scanbox;
use super::theme::{alpha, font, th, W};
use super::w::{self, Btn};
use chrono::{Datelike, Local};
use egui::{Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use huck::fmt;
use huck::i18n::{fill, lang, t, Lang};
use huck::model::{ContactKind, Dir, Status, Transfer};
use huck::sys;

impl HuckApp {
    pub fn main_pane(&mut self, ui: &mut Ui, main: Rect) {
        if !self.stage.is_empty() {
            self.staged_view(ui, main);
            return;
        }
        let Some(pid) = self.sel.clone().filter(|p| self.m.contact(p).is_some()) else {
            self.empty_pane(ui, main);
            return;
        };
        let th = th();
        let head = Rect::from_min_size(main.min, Vec2::new(main.width(), 64.0));
        self.header(ui, head, &pid);
        ui.painter().hline(head.x_range(), head.bottom(), Stroke::new(1.0, th.line));

        let dz = Rect::from_min_max(
            Pos2::new(main.left() + 18.0, main.bottom() - 18.0 - th.drop_h),
            Pos2::new(main.right() - 18.0, main.bottom() - 18.0),
        );
        let hist = Rect::from_min_max(Pos2::new(main.left(), head.bottom() + 1.0), Pos2::new(main.right(), dz.top() - 10.0));
        self.history(ui, hist, &pid);
        self.drop_zone(ui, dz, &pid);
    }

    fn empty_pane(&mut self, ui: &mut Ui, main: Rect) {
        let th = th();
        let tx = t();
        let c = main.center();
        if !self.m.contacts.is_empty() {
            // friends exist, nobody picked: the mark, quiet, and one line
            logo::paint_centered(ui.painter(), Pos2::new(c.x, c.y - 18.0), 30.0, Art::MarkMono, alpha(th.muted, 0.55));
            let g = w::galley(ui, tx.pick_friend, font(th.fs_ui, W::Regular), th.muted);
            let gw = g.size().x;
            w::draw_galley(ui.painter(), Pos2::new(c.x - gw / 2.0, c.y + 10.0), g);
            return;
        }
        // welcome: app tile, heading, the two ways to connect (no explanations)
        let ctx = ui.ctx().clone();
        let g_title = w::galley(ui, tx.welcome_title, font(th.fs_page, W::Head), th.text);
        let gap = 12.0;
        let card_w = th.choice_w.min((main.width() - 48.0 - gap) / 2.0);
        let copied = self.just_copied();
        let choices = [
            (if copied { icons::CHECK } else { icons::COPY }, if copied { tx.copied } else { tx.copy_code }),
            (icons::CLIPBOARD_PASTE, tx.choice_paste),
        ];
        let card_h = 16.0 + 34.0 + 12.0 + w::galley(ui, tx.copy_code, font(th.fs_body, W::Semibold), th.text).size().y + 16.0;
        let mark = 56.0;
        let total = mark + 22.0 + g_title.size().y + 28.0 + card_h;
        let mut y = (c.y - total / 2.0).max(main.top() + 24.0);
        logo::paint_centered(ui.painter(), Pos2::new(c.x, y + mark / 2.0), mark, Art::Icon, egui::Color32::WHITE);
        y += mark + 22.0;
        let (tw, th1) = (g_title.size().x, g_title.size().y);
        w::draw_galley(ui.painter(), Pos2::new(c.x - tw / 2.0, y), g_title);
        y += th1 + 28.0;
        let x0 = c.x - (2.0 * card_w + gap) / 2.0;
        for (i, (ic, title)) in choices.into_iter().enumerate() {
            let r = Rect::from_min_size(Pos2::new(x0 + i as f32 * (card_w + gap), y), Vec2::new(card_w, card_h));
            let resp = ui.interact(r, ui.id().with(("choice", i)), Sense::click());
            let hovered = resp.hovered();
            ui.painter().rect(r, th.r_card, if hovered { th.s3 } else { th.s2 }, Stroke::new(1.0, th.line), StrokeKind::Inside);
            let it = Rect::from_min_size(Pos2::new(r.left() + 16.0, r.top() + 16.0), Vec2::splat(34.0));
            ui.painter().rect_filled(it, th.r_tile, th.s1);
            w::icon(ui.painter(), it.center(), ic, th.icon, th.accent);
            let g1 = w::galley(ui, title, font(th.fs_body, W::Semibold), th.text);
            w::draw_galley(ui.painter(), Pos2::new(r.left() + 16.0, it.bottom() + 12.0), g1);
            if resp.has_focus() {
                w::focus_ring(ui.painter(), r, th.r_card);
            }
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                if i == 0 {
                    self.copy_code(&ctx);
                } else {
                    // a code already in the clipboard goes straight into the field
                    self.open_add_with_clipboard();
                }
            }
        }
    }

    fn header(&mut self, ui: &mut Ui, head: Rect, pid: &str) {
        let th = th();
        let tx = t();
        let Some(c) = self.m.contact(pid).cloned() else { return };
        let cy = head.center().y;
        let online = self.m.online(pid);
        w::avatar(ui.painter(), Pos2::new(head.left() + 18.0 + 19.0, cy), 38.0, &c.name, w::avatar_color(pid), false, false, th.s1);
        let x0 = head.left() + 18.0 + 38.0 + 12.0;
        let g1 = w::galley_trunc(ui, &c.name, font(th.fs_title, W::Head), th.text, 260.0);
        let request = self.m.has_request(pid);
        // status line: parts with separator dots, the encryption note in the check color
        let mut parts: Vec<(Option<char>, &str, egui::Color32)> = Vec::new();
        match c.kind {
            ContactKind::New if request => parts.push((None, tx.st_wants_friend, th.accent)),
            ContactKind::New => parts.push((None, tx.st_new_in, th.muted)),
            ContactKind::Outgoing => parts.push((None, tx.st_outgoing, th.muted)),
            ContactKind::Friend if online => {
                parts.push((None, tx.st_online, th.ok));
                match self.m.presence.get(pid).and_then(|p| p.relay) {
                    Some(true) => parts.push((None, tx.conn_relay, th.muted)),
                    Some(false) => parts.push((None, tx.conn_direct, th.muted)),
                    None => {}
                }
                parts.push((Some(icons::LOCK), tx.encrypted, th.safe));
            }
            ContactKind::Friend => parts.push((None, tx.st_offline, th.muted)),
        }
        let f2 = font(th.fs_small, W::Regular);
        // line boxes as in the mockup: name, 3 px, status
        let (l1, l2) = (w::line_h(th.fs_title), w::line_h(th.fs_small));
        let w1 = g1.size().x;
        let top = cy - (l1 + 3.0 + l2) / 2.0;
        let h1 = w::draw_in_line(ui.painter(), x0, top, l1, g1);
        let ly = top + h1 + 3.0 + l2 / 2.0;
        let mut x = x0;
        for (i, (ic, label, col)) in parts.into_iter().enumerate() {
            if i > 0 {
                ui.painter().circle_filled(Pos2::new(x + 6.0 + 1.5, ly), 1.5, th.line2);
                x += 6.0 + 3.0 + 6.0;
            }
            if let Some(ic) = ic {
                w::icon(ui.painter(), Pos2::new(x + 6.5, ly), ic, 13.0, col);
                x += 13.0 + 4.0;
            }
            let g = w::galley(ui, label, f2.clone(), col);
            x += w::text_at(ui, x, ly, g);
        }
        if c.kind == ContactKind::New {
            tag(ui, Pos2::new(x0 + w1 + 8.0, top + h1 / 2.0));
        }

        let act = Rect::from_min_max(Pos2::new(head.right() - 340.0, head.top()), Pos2::new(head.right() - 14.0, head.bottom()));
        let mut aui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(act)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        aui.spacing_mut().item_spacing.x = 8.0;
        if c.kind == ContactKind::New {
            if Btn::new(tx.block).icon(icons::BAN).show(&mut aui).clicked() {
                self.eng.block(pid);
            }
            // an open friend request: saving is accepting it
            let save = if request { Btn::new(tx.accept).icon(icons::CHECK).primary() } else { Btn::new(tx.save).icon(icons::USER_PLUS) };
            if save.show(&mut aui).clicked() {
                self.eng.save_contact(pid);
            }
            return;
        }
        let more = w::tile(&mut aui, icons::MORE, 34.0, egui::Color32::TRANSPARENT, th.muted, true, tx.more);
        let folder = w::tile(&mut aui, icons::FOLDER, 34.0, egui::Color32::TRANSPARENT, th.muted, true, tx.open_downloads);
        if folder.clicked() {
            let _ = std::fs::create_dir_all(&self.m.download_dir);
            sys::open_path(&self.m.download_dir);
        }
        if more.clicked() {
            self.menu_open = !self.menu_open;
        }
        if self.menu_open {
            self.more_menu(ui, more.rect, pid);
        }
    }

    fn more_menu(&mut self, ui: &mut Ui, anchor: Rect, pid: &str) {
        let th = th();
        let tx = t();
        let ctx = ui.ctx().clone();
        let items = [(icons::USER_MINUS, tx.remove, th.text, 0u8), (icons::BAN, tx.block, th.bad, 1u8)];
        let width = 180.0;
        let mut clicked = None;
        let area = egui::Area::new(ui.id().with("more-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(anchor.right() - width, anchor.bottom() + 6.0))
            .show(&ctx, |ui| {
                egui::Frame::new()
                    .fill(th.s2)
                    .stroke(Stroke::new(1.0, th.line))
                    .corner_radius(th.r_card)
                    .inner_margin(4)
                    .shadow(egui::epaint::Shadow { offset: [0, 6], blur: 18, spread: 0, color: th.shadow })
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(0.0, th.item_gap);
                        for (ic, label, col, id) in items {
                            let (r, resp) = ui.allocate_exact_size(Vec2::new(width - 8.0, 32.0), Sense::click());
                            if resp.hovered() {
                                ui.painter().rect_filled(r, th.r_small, th.s3);
                            }
                            let _ = th.item_gap;
                            w::icon(ui.painter(), Pos2::new(r.left() + 10.0 + 7.0, r.center().y), ic, 14.0, col);
                            let g = w::galley(ui, label, font(th.fs_ui, W::Regular), col);
                            w::text_at(ui, r.left() + 34.0, r.center().y, g);
                            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                clicked = Some(id);
                            }
                        }
                    });
            });
        let outside = ctx.input(|i| i.pointer.any_pressed())
            && !area.response.contains_pointer()
            && !anchor.contains(ctx.input(|i| i.pointer.interact_pos()).unwrap_or_default());
        if outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.menu_open = false;
        }
        match clicked {
            Some(0) => {
                self.eng.remove_contact(pid);
                self.menu_open = false;
            }
            Some(_) => {
                self.eng.block(pid);
                self.menu_open = false;
            }
            None => {}
        }
    }

    fn history(&mut self, ui: &mut Ui, rect: Rect, pid: &str) {
        let th = th();
        let tx = t();
        let items: Vec<Transfer> = self.m.history.iter().filter(|t| t.peer == pid).cloned().collect();
        let mut hui = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(("hist", pid)));
        hui.set_clip_rect(rect);
        if items.is_empty() {
            // quiet hint in the middle; the drop zone below stays
            let c = rect.center();
            let name = self.m.name_of(pid);
            let ring = Rect::from_center_size(Pos2::new(c.x, c.y - 34.0), Vec2::splat(42.0));
            hui.painter().rect(ring, th.r_card, th.s2, Stroke::new(1.0, th.line), StrokeKind::Inside);
            w::icon(hui.painter(), ring.center(), icons::ARROW_UP_DOWN, th.icon, th.muted);
            let g1 = w::galley(&hui, tx.nohist_title, font(th.fs_body + 1.0, W::Head), th.text);
            let (w1, h1) = (g1.size().x, g1.size().y);
            w::draw_galley(hui.painter(), Pos2::new(c.x - w1 / 2.0, ring.bottom() + 16.0), g1);
            let g2 = w::galley(&hui, fill(tx.nohist_sub, &[("name", &name)]), font(th.fs_small, W::Regular), th.muted);
            let w2 = g2.size().x;
            w::draw_galley(hui.painter(), Pos2::new(c.x - w2 / 2.0, ring.bottom() + 16.0 + h1 + 5.0), g2);
            return;
        }
        let name = self.m.name_of(pid);
        egui::ScrollArea::vertical()
            .id_salt(("hist-scroll", pid))
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(&mut hui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(0.0, 10.0);
                ui.add_space(4.0);
                let mut last_day = None;
                let inner_w = rect.width() - 36.0;
                for tr in &items {
                    let day = tr.at.date_naive();
                    if last_day != Some(day) {
                        last_day = Some(day);
                        let g = w::caps(ui, &day_label(tr), th.muted);
                        let lab_h = w::line_h(th.fs_tiny);
                        let (r, _) = ui.allocate_exact_size(Vec2::new(rect.width(), 10.0 + lab_h), Sense::hover());
                        let gw = g.size().x;
                        w::draw_in_line(ui.painter(), r.center().x - gw / 2.0, r.top() + 10.0, lab_h, g);
                    }
                    self.history_item(ui, tr, &name, rect.left() + 18.0, inner_w);
                }
                ui.add_space(4.0);
            });
    }

    fn history_item(&mut self, ui: &mut Ui, tr: &Transfer, name: &str, left: f32, avail: f32) {
        let th = th();
        let tx = t();
        let me = tr.dir == Dir::Out;
        let time = tr.at.format("%H:%M").to_string();
        // a folder reads "Fotos" with "24 files · 1.3 GB"
        let (unit_ic, title, what_sub) = super::notify::what(tr);
        let size = if tr.folders.is_empty() { fmt::size(tr.total_size()) } else { what_sub };
        let from = fill(tx.from, &[("name", name)]);
        let (line, line_col, check) = match &tr.status {
            Status::Preparing => {
                let pct = tr.progress.as_ref().map(|p| p.done * 100 / p.total.max(1)).unwrap_or(0);
                (format!("{size} · {} … {pct} %", tx.preparing), th.muted, false)
            }
            Status::Waiting if me => (format!("{size} · {}", tx.waiting_for_them), th.muted, false),
            Status::Waiting => (format!("{size} · {from} · {time} · {}", tx.waiting_for_you), th.muted, false),
            Status::Running => (progress_parts(tr).0, th.muted, false),
            Status::Verifying => (format!("{size} · {} …", tx.verifying), th.muted, false),
            Status::Done if me => (format!("{size} · {} · {time}", tx.sent), th.muted, true),
            Status::Done => (format!("{size} · {from} · {time}"), th.muted, false),
            // the scan box below names the threat and the quarantine
            Status::Quarantined if tr.scan_on => (format!("{size} · {from} · {time}"), th.muted, false),
            Status::Quarantined => (format!("{size} · {}", tx.quarantined), th.bad, false),
            Status::Declined if me => (format!("{size} · {}", fill(tx.declined_by_them, &[("name", name)])), th.muted, false),
            Status::Declined => (format!("{size} · {}", tx.declined), th.muted, false),
            Status::Canceled { by_me: false } => (format!("{size} · {}", fill(tx.canceled_by_them, &[("name", name)])), th.muted, false),
            Status::Canceled { .. } => (format!("{size} · {}", tx.canceled), th.muted, false),
            Status::Interrupted => (format!("{size} · {}", tx.interrupted), th.muted, false),
            Status::Failed { reason } => (format!("{size} · {}: {reason}", tx.failed), th.bad, false),
        };
        let running = matches!(tr.status, Status::Running);
        let summary = match &tr.status {
            _ if me => None,
            Status::Waiting => scanbox::offer(&self.m, tr),
            Status::Verifying if tr.scan_on => Some(scanbox::running(tr)),
            Status::Done | Status::Quarantined => scanbox::result(tr, true),
            _ => None,
        };
        // fixed card widths like the mockup; wider with progress or a scan box
        let card_w = if running || summary.is_some() { th.card_wide_w } else { th.card_w }.min(avail);
        let text_w = card_w - 12.0 - 40.0 - 12.0 - 16.0;
        let vt_threat = scanbox::vt_threat(tr);
        let kept_f = |blocked_too: bool| {
            tr.files.iter().any(|f| {
                (f.fate.is_none() || (blocked_too && f.fate == Some(huck::scan::Fate::Blocked)))
                    && f.path.is_some()
                    && f.scan.as_ref().is_some_and(|s| s.is_threat())
            })
        };
        let kept = kept_f(true);
        let releasable = kept_f(false);
        // what the folder links point at: the first file or folder that left quarantine
        let open_path = tr.shown_path();
        let g1 = w::galley_trunc(ui, &title, font(th.fs_body, W::Semibold), th.text, text_w);
        let check_w = if check { th.icon_small + 6.0 } else { 0.0 };
        let g2 = w::galley_trunc(ui, &line, font(th.fs_small, W::Regular), line_col, text_w - check_w);
        // links
        #[derive(Clone, Copy)]
        enum L {
            Accept,
            AcceptUnchecked,
            Decline,
            Block,
            Cancel,
            Skip,
            Delete,
            Release,
            Folder,
            Open,
        }
        let links: Vec<(L, Option<char>, &str, egui::Color32)> = match &tr.status {
            Status::Waiting if !me && vt_threat => vec![
                (L::Decline, Some(icons::X), tx.decline, th.accent),
                (L::Block, Some(icons::BAN), tx.block, th.bad),
                (L::Accept, None, tx.accept_anyway, th.muted),
            ],
            Status::Waiting if !me => {
                let mut v = vec![
                    (L::Accept, Some(icons::CHECK), tx.accept, th.accent),
                    (L::Decline, Some(icons::X), tx.decline, th.muted),
                ];
                if tr.scan_on {
                    v.push((L::AcceptUnchecked, Some(icons::SKIP_FORWARD), tx.accept_unchecked, th.muted));
                }
                v
            }
            Status::Preparing | Status::Waiting | Status::Running => vec![(L::Cancel, Some(icons::X), tx.cancel, th.muted)],
            Status::Verifying if tr.scan_on && !me => vec![(L::Skip, Some(icons::SKIP_FORWARD), tx.skip_scan, th.muted)],
            Status::Quarantined if kept => {
                let mut v = vec![(L::Delete, Some(icons::TRASH), tx.delete, th.bad)];
                if releasable {
                    v.push((L::Release, Some(icons::LOCK_OPEN), tx.release, th.muted));
                }
                v
            }
            Status::Done | Status::Quarantined if !me && open_path.is_some() => {
                let mut v = vec![(L::Folder, Some(icons::FOLDER_OPEN), tx.show_in_folder, th.accent)];
                if tr.files.len() == 1 && tr.folders.is_empty() || tr.single_folder() {
                    v.push((L::Open, None, tx.open, th.accent));
                }
                v
            }
            _ => vec![],
        };
        let (speed, left_s) = if running { (progress_parts(tr).1, progress_parts(tr).2) } else { (None, None) };
        let g_speed = speed.map(|s| w::galley(ui, s, font(th.fs_speed, W::Head), th.accent));
        let g_left = left_s.map(|s| w::galley(ui, s, font(th.fs_small, W::Regular), th.muted));
        // line boxes as in the mockup (CSS line-height), not the tighter font rows
        let (l1, l2, l_speed) = (w::line_h(th.fs_body), w::line_h(th.fs_small), w::line_h(th.fs_speed));
        let speed_h = if running && g_speed.is_some() { 6.0 + l_speed } else { 0.0 };
        let box_h = summary.as_ref().map_or(0.0, |s| 10.0 + scanbox::height(ui, s, text_w));
        let text_h = l1 + 3.0 + l2 + if running { 10.0 + th.pbar_h + speed_h } else { 0.0 } + box_h + if links.is_empty() { 0.0 } else { 9.0 + l2 };
        let item_h = 1.0 + 12.0 + text_h.max(40.0) + 12.0 + 1.0;
        let (row, _) = ui.allocate_exact_size(Vec2::new(avail + 36.0, item_h), Sense::hover());
        let x = if me { left + avail - card_w } else { left };
        let r = Rect::from_min_size(Pos2::new(x, row.top()), Vec2::new(card_w, item_h));
        let bad = kept || matches!(tr.status, Status::Failed { .. });
        let (fill_c, line_c) = if me {
            (th.me_bg, th.me_line)
        } else if bad {
            (th.s2, th.bad_line)
        } else {
            (th.s2, th.line)
        };
        ui.painter().rect(r, th.r_card, fill_c, Stroke::new(1.0, line_c), StrokeKind::Inside);
        let fi = Rect::from_min_size(Pos2::new(r.left() + 12.0, r.top() + 12.0), Vec2::splat(40.0));
        ui.painter().rect_filled(fi, th.r_tile, if bad { th.bad_bg } else { th.s1 });
        let file_ic = if kept { icons::FILE_X } else { unit_ic };
        w::icon(ui.painter(), fi.center(), file_ic, th.icon_file, if bad { th.bad } else { th.accent });
        let tx0 = fi.right() + 12.0;
        let mut y = r.top() + 1.0 + 12.0;
        if text_h < 40.0 {
            y += (40.0 - text_h) / 2.0;
        }
        y += w::draw_in_line(ui.painter(), tx0, y, l1, g1) + 3.0;
        if check {
            w::icon(ui.painter(), Pos2::new(tx0 + th.icon_small / 2.0, y + l2 / 2.0), icons::CHECK_CHECK, th.icon_small, th.ok);
        }
        y += w::draw_in_line(ui.painter(), tx0 + check_w, y, l2, g2);
        if running {
            y += 10.0;
            // room for the tilted block at the tip
            let pr = Rect::from_min_size(Pos2::new(tx0, y), Vec2::new(text_w - th.pbar_tip / 2.0, th.pbar_h));
            let frac = tr.progress.as_ref().map(|p| p.done as f32 / p.total.max(1) as f32).unwrap_or(0.0);
            w::progress(ui.painter(), pr, frac);
            y += th.pbar_h;
            if let Some(gs) = g_speed {
                y += 6.0;
                w::baseline_pair(ui.painter(), Rect::from_min_size(Pos2::new(tx0, y), Vec2::new(text_w, l_speed)), gs, g_left);
                y += l_speed;
            }
        }
        if let Some(s) = &summary {
            y += 10.0;
            let h = box_h - 10.0;
            scanbox::paint(ui, Rect::from_min_size(Pos2::new(tx0, y), Vec2::new(text_w, h)), s);
            y += h;
        }
        if !links.is_empty() {
            y += 9.0;
            let lr = Rect::from_min_size(Pos2::new(tx0, y), Vec2::new(text_w, l2));
            let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(lr).layout(egui::Layout::left_to_right(egui::Align::Center)));
            lui.spacing_mut().item_spacing.x = 16.0;
            for (kind, ic, label, col) in links {
                if w::link(&mut lui, ic, label, col).clicked() {
                    let p = open_path.clone();
                    match kind {
                        L::Accept => self.eng.decide(tr.id, true),
                        L::AcceptUnchecked => self.eng.accept_unchecked(tr.id),
                        L::Decline => self.eng.decide(tr.id, false),
                        L::Block => self.eng.block(&tr.peer),
                        L::Cancel => self.eng.cancel(tr.id),
                        L::Skip => self.eng.skip_scan(tr.id),
                        L::Delete => self.eng.delete_kept(tr.id),
                        L::Release => self.eng.release_kept(tr.id),
                        L::Folder => {
                            if let Some(p) = p {
                                sys::show_in_folder(&p);
                            }
                        }
                        L::Open => {
                            if let Some(p) = p {
                                sys::open_path(&p);
                            }
                        }
                    }
                }
            }
        }
    }

    fn drop_zone(&mut self, ui: &mut Ui, dz: Rect, pid: &str) {
        let th = th();
        let tx = t();
        let ctx = ui.ctx().clone();
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let name = self.m.name_of(pid);
        let border = if hovering { th.accent } else { th.dash };
        if hovering {
            ui.painter().rect_filled(dz, th.r_panel, alpha(th.accent, 0.06));
        }
        w::dashed_rrect(ui.painter(), dz.shrink(0.75), th.r_panel, Stroke::new(1.5, border));
        let cy = dz.center().y;
        let isz = 18.0;
        if hovering {
            let g = w::galley(ui, fill(tx.drop_release, &[("name", &name)]), font(th.fs_body, W::Semibold), th.accent);
            let gw = g.size().x;
            let total = isz + 12.0 + gw;
            let x = dz.center().x - total / 2.0;
            w::icon(ui.painter(), Pos2::new(x + isz / 2.0, cy), icons::UPLOAD, isz, th.accent);
            w::text_at(ui, x + isz + 12.0, cy, g);
            return;
        }
        let mut job = egui::text::LayoutJob::default();
        let reg = egui::TextFormat::simple(font(th.fs_ui + 0.5, W::Regular), th.muted);
        let bold = egui::TextFormat::simple(font(th.fs_ui + 0.5, W::Semibold), th.text);
        job.append(tx.drop_pre, 0.0, reg.clone());
        job.append(&name, 0.0, bold);
        job.append(tx.drop_post, 0.0, reg);
        let btn = Btn::new(tx.choose);
        let bw = btn.natural_width(ui);
        job.wrap.max_width = (dz.width() - 40.0 - isz - 24.0 - bw).max(80.0);
        job.wrap.max_rows = 2;
        let g = ui.painter().layout_job(job);
        let gw = g.size().x;
        let total = isz + 12.0 + gw + 12.0 + bw;
        let x = dz.center().x - total / 2.0;
        w::icon(ui.painter(), Pos2::new(x + isz / 2.0, cy), icons::UPLOAD, isz, th.muted);
        w::text_at(ui, x + isz + 12.0, cy, g);
        let br = Rect::from_min_size(Pos2::new(x + isz + 12.0 + gw + 12.0, cy - th.btn_h / 2.0), Vec2::new(bw, th.btn_h));
        if btn.show_at(ui, br, ui.id().with("choose")).clicked() {
            self.pick_files(&ctx);
        }
    }
}

fn day_label(tr: &Transfer) -> String {
    let tx = t();
    let today = Local::now().date_naive();
    let d = tr.at.date_naive();
    if d == today {
        tx.today.to_string()
    } else if Some(d) == today.pred_opt() {
        tx.yesterday.to_string()
    } else if lang() == Lang::De {
        format!("{}.{}.{}", d.day(), d.month(), d.year())
    } else {
        d.format("%Y-%m-%d").to_string()
    }
}
