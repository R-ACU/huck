//! First start: one quiet screen in the main window. Logo, one line, the
//! name (filled with the Windows user name), Continue. No tour, no texts.
//! Stored as `Settings::onboarded`; the service already runs and receives
//! before it, with the filled-in name.

use super::app::HuckApp;
use super::logo::{self, Art};
use super::theme::{font, th, W};
use super::w::{self, Btn};
use egui::{Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};
use huck::i18n::t;

/// Longest display name (same limit as in the settings).
pub const MAX_NAME: usize = 40;
/// Which of the heading variants in `Texts::onboard_titles` is shown.
const TITLE: usize = 0;

impl HuckApp {
    /// The first-start screen is up (main window only, never for a process
    /// that only shows notifications).
    pub fn onboarding(&self) -> bool {
        match &self.shot {
            Some(s) => s.view == super::shot::SView::Onboarding,
            None => !self.m.settings.onboarded,
        }
    }

    pub fn onboarding_view(&mut self, ui: &mut Ui, body: Rect) {
        let th = th();
        let tx = t();
        ui.painter().rect(body, th.r_panel, th.s1, Stroke::new(1.0, th.line), StrokeKind::Inside);
        let col_w = th.onboard_w.min(body.width() - 48.0);
        let mark = 64.0;
        let g_title = w::galley(ui, tx.onboard_titles[TITLE], font(th.fs_hero, W::Head), th.text);
        let lab_h = w::line_h(th.fs_tiny);
        let total = mark + 26.0 + g_title.size().y + 34.0 + lab_h + 8.0 + th.input_h + 14.0 + th.btn_lg_h;
        let c = body.center();
        let mut y = (c.y - total / 2.0 - 12.0).max(body.top() + 24.0);
        logo::paint_centered(ui.painter(), Pos2::new(c.x, y + mark / 2.0), mark, Art::Icon, egui::Color32::WHITE);
        y += mark + 26.0;
        let (tw, th1) = (g_title.size().x, g_title.size().y);
        w::draw_galley(ui.painter(), Pos2::new(c.x - tw / 2.0, y), g_title);
        y += th1 + 34.0;
        let x0 = c.x - col_w / 2.0;
        let g = w::caps(ui, tx.onboard_name, th.muted);
        w::draw_in_line(ui.painter(), x0 + 2.0, y, lab_h, g);
        y += lab_h + 8.0;
        let field = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(col_w, th.input_h));
        let mut fui = ui.new_child(egui::UiBuilder::new().max_rect(field).id_salt("onboard-name"));
        let resp = w::input(&mut fui, &mut self.name_draft, tx.onboard_name, col_w, None, false);
        if self.name_draft.chars().count() > MAX_NAME {
            self.name_draft = self.name_draft.chars().take(MAX_NAME).collect();
        }
        if self.frame < 3 {
            resp.request_focus();
        }
        y += th.input_h + 14.0;
        let name: String = self.name_draft.trim().to_string();
        let ok = !name.is_empty();
        let br = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(col_w, th.btn_lg_h));
        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let b = Btn::new(tx.onboard_continue).primary().large().enabled(ok);
        let clicked = b.show_at(ui, br, ui.id().with("onboard-go")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
        if ok && (clicked || enter) && self.shot.is_none() {
            let mut s = self.m.settings.clone();
            s.display_name = name.chars().take(MAX_NAME).collect();
            s.onboarded = true;
            self.name_draft = s.display_name.clone();
            self.m.settings = s.clone();
            self.eng.set_settings(s);
        }
    }
}
