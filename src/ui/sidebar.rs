//! Left panel: header, request card, contact groups, own profile with hidden code.

use super::app::{HuckApp, View};
use super::theme::{alpha, font, th, W};
use super::w::{self, Btn};
use super::icons;
use egui::{Pos2, Rect, Sense, Stroke, Ui, Vec2};
use huck::i18n::{fill, t};
use huck::model::{Contact, ContactKind};

impl HuckApp {
    pub fn sidebar(&mut self, ui: &mut Ui, side: Rect) {
        let th = th();
        let tx = t();
        let ctx = ui.ctx().clone();
        let x0 = side.left();
        let x1 = side.right();
        let mut y = side.top();

        // ---- header: "Freunde" + search + add
        let row = Rect::from_min_max(Pos2::new(x0 + 16.0, y + 14.0), Pos2::new(x1 - 12.0, y + 14.0 + 30.0));
        let g = w::galley(ui, tx.friends, font(th.fs_h3, W::Head), th.text);
        w::text_at(ui, row.left(), row.center().y, g);
        let mut hui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(row)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        hui.spacing_mut().item_spacing.x = 6.0;
        if w::tile(&mut hui, icons::USER_PLUS, 30.0, th.s2, th.muted, false, tx.add_friend).clicked() {
            self.open_add();
        }
        let search_bg = if self.search_open { th.s3 } else { th.s2 };
        if w::tile(&mut hui, icons::SEARCH, 30.0, search_bg, th.muted, false, tx.search_hint).clicked() {
            self.search_open = !self.search_open;
            self.search_focus = self.search_open;
            if !self.search_open {
                self.search.clear();
            }
        }
        y = row.bottom() + 8.0;

        if self.search_open {
            let r = Rect::from_min_size(Pos2::new(x0 + 10.0, y + 2.0), Vec2::new(side.width() - 20.0, th.input_h));
            let mut sui = ui.new_child(egui::UiBuilder::new().max_rect(r));
            let resp = w::input(&mut sui, &mut self.search, tx.search_hint, r.width(), None, false);
            if std::mem::take(&mut self.search_focus) {
                resp.request_focus();
            }
            y = r.bottom() + 4.0;
        }

        // ---- requests card (people who are no contact yet; see Model::open_requests)
        let reqs: Vec<huck::model::Request> = self.m.open_requests().into_iter().cloned().collect();
        if !reqs.is_empty() {
            let n = reqs.len();
            let lab_h = w::line_h(th.fs_tiny);
            let rows_h = n as f32 * 30.0 + (n.saturating_sub(1)) as f32 * 8.0;
            let card = Rect::from_min_size(Pos2::new(x0 + 10.0, y + 4.0), Vec2::new(side.width() - 20.0, 1.0 + 10.0 + lab_h + 8.0 + rows_h + 10.0 + 1.0));
            ui.painter().rect(card, th.r_card, th.s2, Stroke::new(1.0, th.line), egui::StrokeKind::Inside);
            let label = if n == 1 {
                tx.request.to_string()
            } else {
                fill(tx.requests_n, &[("n", &n.to_string())])
            };
            let g = w::caps(ui, &label, th.muted);
            w::draw_in_line(ui.painter(), card.left() + 12.0, card.top() + 11.0, lab_h, g);
            let mut ry = card.top() + 11.0 + lab_h + 8.0;
            for r in reqs {
                let rr = Rect::from_min_size(Pos2::new(card.left() + 12.0, ry), Vec2::new(card.width() - 22.0, 30.0));
                w::avatar(ui.painter(), Pos2::new(rr.left() + 15.0, rr.center().y), 30.0, &r.name, w::avatar_color(&r.id), false, false, th.s2);
                let g = w::galley_trunc(ui, &r.name, font(th.fs_body, W::Regular), th.text, rr.width() - 30.0 - 10.0 - 76.0);
                w::text_at(ui, rr.left() + 30.0 + 10.0, rr.center().y, g);
                let mut aui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rr)
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                );
                aui.spacing_mut().item_spacing.x = 10.0;
                if w::tile(&mut aui, icons::X, 30.0, th.s1, th.muted, true, tx.decline).clicked() {
                    self.eng.decline_request(&r.id);
                }
                if w::tile(&mut aui, icons::CHECK, 30.0, th.accent, th.on_accent, false, tx.accept).clicked() {
                    self.eng.accept_request(&r.id);
                    self.select(&r.id);
                }
                ry += 38.0;
            }
            y = card.bottom() + 6.0;
        }

        // ---- profile (bottom)
        let me = Rect::from_min_max(Pos2::new(x0, side.bottom() - 59.0), side.max);
        ui.painter().hline(me.x_range(), me.top(), Stroke::new(1.0, th.line));
        self.profile_row(ui, Rect::from_min_max(Pos2::new(me.left(), me.top() + 1.0), me.max), &ctx);

        // ---- groups
        let list = Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, me.top() - 1.0));
        let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(list).id_salt("list"));
        lui.set_clip_rect(list);
        egui::ScrollArea::vertical()
            .id_salt("friends-scroll")
            .auto_shrink([false, false])
            .show(&mut lui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                self.groups(ui, list.width());
            });
    }

    fn groups(&mut self, ui: &mut Ui, width: f32) {
        let th = th();
        let tx = t();
        let q = self.search.trim().to_lowercase();
        let matches = |c: &&Contact| q.is_empty() || c.name.to_lowercase().contains(&q);
        let newbies: Vec<Contact> = self.m.contacts.iter().filter(|c| c.kind != ContactKind::Friend).filter(matches).cloned().collect();
        let mut online: Vec<Contact> = self
            .m
            .contacts
            .iter()
            .filter(|c| c.kind == ContactKind::Friend && self.m.online(&c.id))
            .filter(matches)
            .cloned()
            .collect();
        let mut offline: Vec<Contact> = self
            .m
            .contacts
            .iter()
            .filter(|c| c.kind == ContactKind::Friend && !self.m.online(&c.id))
            .filter(matches)
            .cloned()
            .collect();
        online.sort_by_key(|c| c.name.to_lowercase());
        offline.sort_by_key(|c| c.name.to_lowercase());

        if self.m.contacts.is_empty() {
            // the welcome lives in the content area; here only a quiet line
            if self.m.open_requests().is_empty() {
                ui.add_space(12.0);
                let g = w::galley_wrap(ui, tx.side_empty, font(th.fs_small, W::Regular), th.muted, width - 36.0);
                let (r, _) = ui.allocate_exact_size(Vec2::new(width, g.size().y), Sense::hover());
                w::draw_galley(ui.painter(), Pos2::new(r.left() + 18.0, r.top()), g);
            }
            return;
        }
        if !q.is_empty() && newbies.is_empty() && online.is_empty() && offline.is_empty() {
            self.group_label(ui, width, tx.no_match);
            return;
        }
        if !newbies.is_empty() {
            self.group_label(ui, width, tx.grp_new);
            self.rows(ui, width, &newbies);
        }
        if !online.is_empty() {
            self.group_label(ui, width, &fill(tx.grp_online, &[("n", &online.len().to_string())]));
            self.rows(ui, width, &online);
        }
        if !offline.is_empty() {
            self.group_label(ui, width, tx.grp_offline);
            self.rows(ui, width, &offline);
        }
        ui.add_space(8.0);
    }

    fn group_label(&self, ui: &mut Ui, width: f32, text: &str) {
        let th = th();
        let g = w::caps(ui, text, th.muted);
        let lab_h = w::line_h(th.fs_tiny);
        let (r, _) = ui.allocate_exact_size(Vec2::new(width, 12.0 + lab_h + 6.0), Sense::hover());
        w::draw_in_line(ui.painter(), r.left() + 18.0, r.top() + 12.0, lab_h, g);
    }

    fn rows(&mut self, ui: &mut Ui, width: f32, list: &[Contact]) {
        let th = th();
        let tx = t();
        for c in list.iter() {
            // 42 px row plus a 4 px gap below: hover and selection never touch
            let (outer, _) = ui.allocate_exact_size(Vec2::new(width, th.row_h + th.item_gap), Sense::hover());
            let r = Rect::from_min_max(Pos2::new(outer.left() + 8.0, outer.top()), Pos2::new(outer.right() - 8.0, outer.top() + th.row_h));
            let resp = ui.interact(r, ui.id().with(("row", &c.id)), Sense::click());
            let sel = self.sel.as_deref() == Some(c.id.as_str()) && self.view == View::Main;
            let hovered = resp.hovered() || self.shot_row_hover.as_deref() == Some(c.id.as_str());
            if sel {
                ui.painter().rect_filled(r, th.r_item, th.s2);
            } else if hovered {
                ui.painter().rect_filled(r, th.r_item, th.hover);
            }
            let online = self.m.online(&c.id);
            let offline_friend = c.kind == ContactKind::Friend && !online;
            let ring = if sel { th.s2 } else if hovered { th.hover } else { th.dot_ring };
            w::avatar(ui.painter(), Pos2::new(r.left() + 10.0 + 15.0, r.center().y), 30.0, &c.name, w::avatar_color(&c.id), online, offline_friend, ring);
            let col = if offline_friend { alpha(th.text, th.offline_alpha) } else { th.text };
            let unread = self.unread.get(&c.id).copied().unwrap_or(0);
            let right_w = if unread > 0 || self.m.has_request(&c.id) { 64.0 } else { 20.0 };
            let tx0 = r.left() + 10.0 + 30.0 + 11.0;
            let g = w::galley_trunc(ui, &c.name, font(th.fs_body, W::Regular), col, r.right() - right_w - tx0);
            w::text_at(ui, tx0, r.center().y, g);
            let request = self.m.has_request(&c.id) && c.kind != ContactKind::Friend;
            if unread > 0 {
                let g = w::galley(ui, fill(tx.n_new, &[("n", &unread.to_string())]), font(th.fs_small - 0.5, W::Semibold), th.accent);
                let gw = g.size().x;
                w::text_at(ui, r.right() - 10.0 - gw, r.center().y, g);
            } else if request {
                // the open friend request belongs to this row, not to a second entry
                let g = w::galley(ui, tx.request, font(th.fs_small - 0.5, W::Semibold), th.accent);
                let gw = g.size().x;
                w::text_at(ui, r.right() - 10.0 - gw, r.center().y, g);
            } else if sel {
                ui.painter().circle_filled(Pos2::new(r.right() - 10.0 - 3.5, r.center().y), 3.5, th.accent);
            }
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                // waiting files go to whoever is picked here, too
                if !self.stage.is_empty() && super::stage::can_send(c) {
                    self.send_staged(&c.id);
                } else {
                    self.select(&c.id);
                }
            }
        }
    }

    fn profile_row(&mut self, ui: &mut Ui, me: Rect, ctx: &egui::Context) {
        let th = th();
        let tx = t();
        let cy = me.center().y;
        let name = self.m.settings.display_name.clone();
        // copy button (right)
        let copied = self.just_copied();
        let b = if copied {
            Btn::new(tx.copied).icon(icons::CHECK)
        } else {
            Btn::new(tx.code_btn).icon(icons::COPY)
        };
        let bw = b.natural_width(ui);
        let br = Rect::from_min_size(Pos2::new(me.right() - 12.0 - bw, cy - th.btn_h / 2.0), Vec2::new(bw, th.btn_h));
        // avatar + name area opens the settings; 6 px clear of the button
        let hit = Rect::from_min_max(Pos2::new(me.left() + 6.0, me.top() + 6.0), Pos2::new(br.left() - 6.0, me.bottom() - 6.0));
        let resp = ui.interact(hit, ui.id().with("me"), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(hit, th.r_item, th.hover);
        }
        if resp.on_hover_text(tx.settings).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            self.open_settings(Some(super::settings::Page::General));
        }
        w::avatar(ui.painter(), Pos2::new(me.left() + 14.0 + 17.0, cy), 34.0, &name, th.self_avatar, false, false, th.s1);
        let tx0 = me.left() + 14.0 + 34.0 + 11.0;
        let g1 = w::galley_trunc(ui, &name, font(th.fs_body, W::Semibold), th.text, hit.right() - tx0 - 4.0);
        let mask_h = 4.0;
        let h1 = g1.size().y;
        let h = h1 + 5.0 + mask_h;
        w::draw_galley(ui.painter(), Pos2::new(tx0, cy - h / 2.0), g1);
        paint_mask(ui.painter(), tx0, cy - h / 2.0 + h1 + 5.0 + mask_h / 2.0, 4.0, th.muted);
        if b.show_at(ui, br, ui.id().with("copy")).on_hover_text(tx.copy_code).clicked() {
            self.copy_code(ctx);
        }
    }
}

/// The hidden code: always dots ("•••• – •••"), never the real code. Painted
/// as shapes, so no font has to carry a bullet. `dot` is the dot diameter;
/// returns the width.
pub fn paint_mask(p: &egui::Painter, left: f32, cy: f32, dot: f32, color: egui::Color32) -> f32 {
    let r = dot / 2.0;
    let gap = dot * 0.75;
    let mut x = left;
    for i in 0..8 {
        if i == 4 {
            let dash = dot * 1.5;
            x += dot * 0.5;
            p.rect_filled(Rect::from_min_size(Pos2::new(x, cy - dot * 0.19), Vec2::new(dash, dot * 0.38)), 0.0, color);
            x += dash + dot * 0.5 + gap;
            continue;
        }
        p.circle_filled(Pos2::new(x + r, cy), r, color);
        x += dot + gap;
    }
    x - gap - left
}
