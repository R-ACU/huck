//! Install and uninstall screens: one quiet window each in the Huck look.
//!
//! Install (huck.exe started outside the install folder): app tile, "Install
//! Huck", "Start with Windows" (on) and Install. It ends a running Huck on the
//! same data folder, copies the exe, creates shortcut and uninstall entry
//! (`huck::install`), starts the installed copy and closes.
//!
//! Uninstall (`huck.exe --uninstall`, also from "Apps" in the Windows
//! settings): "Uninstall Huck?", "Also delete my data" (off), Cancel and
//! Uninstall. It ends service and UI, removes shortcut, autostart value,
//! uninstall entry and the programs folder (the running exe deletes itself
//! after exit) and, only if asked, the data folder.

use super::logo::{self, Art};
use super::theme::{font, th, W};
use super::w::{self, Btn, Kind};
use super::{icons, link::trace, win};
use egui::{Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use huck::i18n::{fill, t};
use huck::install::{self, Targets};
use huck::{brand, store, sys};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Install,
    Uninstall,
}

enum Phase {
    Ask,
    Busy(Receiver<Result<(), String>>),
    Done(Instant),
    Failed(String),
}

pub struct SetupApp {
    mode: Mode,
    targets: Option<Targets>,
    autostart: bool,
    delete_data: bool,
    phase: Phase,
    frame: u64,
    shot: Option<(PathBuf, bool)>,
    hwnd_done: bool,
    /// `HUCK_TEST_SETUP_AUTO=1` (testhooks): press the button by itself.
    auto: bool,
}

/// Window size of both screens (logical px).
pub const SIZE: Vec2 = Vec2::new(400.0, 336.0);

pub fn run(mode: Mode, targets: Option<Targets>, shot: Option<PathBuf>) -> anyhow::Result<()> {
    let title = match mode {
        Mode::Install => fill(t().setup_title, &[]),
        Mode::Uninstall => fill(t().un_btn, &[]),
    };
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("{} {}", brand::APP_NAME, title))
            .with_app_id(brand::APP_NAME)
            .with_inner_size(SIZE)
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_icon(super::app_icon()),
        centered: true,
        ..Default::default()
    };
    #[cfg(feature = "testhooks")]
    let (auto, delete_data) = (
        std::env::var("HUCK_TEST_SETUP_AUTO").as_deref() == Ok("1"),
        std::env::var("HUCK_TEST_UNINSTALL_DATA").as_deref() == Ok("1"),
    );
    #[cfg(not(feature = "testhooks"))]
    let (auto, delete_data) = (false, false);
    eframe::run_native(
        brand::APP_NAME,
        options,
        Box::new(move |cc| {
            super::theme::install_fonts(&cc.egui_ctx);
            super::theme::style(&cc.egui_ctx);
            Ok(Box::new(SetupApp {
                mode,
                targets,
                autostart: true,
                delete_data,
                phase: Phase::Ask,
                frame: 0,
                shot: shot.map(|p| (p, false)),
                hwnd_done: false,
                auto,
            }) as Box<dyn eframe::App>)
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe: {e:?}"))
}

/// The install itself (background thread): end a running Huck on this data
/// folder, copy, shortcut, uninstall entry, start the installed copy.
fn do_install(t: Targets, autostart: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(pid) = install::stop_service(&store::data_dir(), Duration::from_secs(6)) {
        trace(&format!("setup stopped running service {pid}"));
    }
    let installed = install::install(&exe, &t, env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string())?;
    trace(&format!("setup installed {}", installed.display()));
    // the new process may bring its window to the front
    sys::allow_foreground(None);
    std::process::Command::new(&installed)
        .arg(format!("--autostart={}", if autostart { "on" } else { "off" }))
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The uninstall itself (background thread).
fn do_uninstall(t: Targets, delete_data: bool) -> Result<(), String> {
    let data = store::data_dir();
    if let Some(pid) = install::stop_service(&data, Duration::from_secs(6)) {
        trace(&format!("uninstall stopped service {pid}"));
    }
    let exe = std::env::current_exe().ok();
    let r = install::remove(&t, exe.as_deref());
    trace(&format!("uninstall removed {:?} scheduled {:?} dir {} errors {:?}", r.deleted, r.scheduled, r.dir_removed, r.errors));
    let mut errors = r.errors;
    if delete_data {
        // only Huck's own folder: the real one by name, or a test folder
        let ours = if cfg!(feature = "testhooks") {
            store::custom_data_dir().is_some()
        } else {
            data.file_name().is_some_and(|n| n == brand::DATA_DIR_NAME)
        };
        if ours && data.is_dir() {
            if let Err(e) = std::fs::remove_dir_all(&data) {
                errors.push(format!("data: {e}"));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

impl SetupApp {
    fn start(&mut self) {
        let Some(t) = self.targets.clone() else { return };
        let (tx, rx) = channel();
        let (mode, autostart, delete_data) = (self.mode, self.autostart, self.delete_data);
        std::thread::spawn(move || {
            let r = match mode {
                Mode::Install => do_install(t, autostart),
                Mode::Uninstall => do_uninstall(t, delete_data),
            };
            let _ = tx.send(r);
        });
        self.phase = Phase::Busy(rx);
    }

    fn body(&mut self, ui: &mut Ui, full: Rect) {
        let th = th();
        let tx = t();
        let ctx = ui.ctx().clone();
        ui.painter().rect(full, th.r_dialog, th.window, Stroke::new(1.0, th.line), StrokeKind::Inside);
        // drag strip and close
        let bar = Rect::from_min_max(full.min, Pos2::new(full.right(), full.top() + 40.0));
        let drag = ui.interact(bar, ui.id().with("drag"), Sense::click_and_drag());
        if drag.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let busy = matches!(self.phase, Phase::Busy(_));
        let xr = Rect::from_min_size(Pos2::new(full.right() - 6.0 - th.winbtn_w, full.top() + 6.0), Vec2::new(th.winbtn_w, th.winbtn_h));
        let xresp = ui.interact(xr, ui.id().with("close"), Sense::click());
        if xresp.hovered() && !busy {
            ui.painter().rect_filled(xr, th.r_btn, th.close_hover);
        }
        w::icon(ui.painter(), xr.center(), icons::X, 16.0, if xresp.hovered() && !busy { th.close_hover_text } else { th.muted });
        if xresp.clicked() && !busy {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        let col_w = 312.0;
        let x0 = full.center().x - col_w / 2.0;
        let mut y = full.top() + 44.0;
        logo::paint_centered(ui.painter(), Pos2::new(full.center().x, y + 28.0), 56.0, Art::Icon, egui::Color32::WHITE);
        y += 56.0 + 20.0;
        let done = matches!(self.phase, Phase::Done(_));
        let title = match (self.mode, done) {
            (Mode::Install, _) => fill(tx.setup_title, &[]),
            (Mode::Uninstall, false) => fill(tx.un_title, &[]),
            (Mode::Uninstall, true) => fill(tx.un_done, &[]),
        };
        let g = w::galley_trunc(ui, title, font(th.fs_hero, W::Head), th.text, col_w + 40.0);
        let gw = g.size().x;
        let gh = g.size().y;
        w::draw_galley(ui.painter(), Pos2::new(full.center().x - gw / 2.0, y), g);
        y += gh + 24.0;

        // the one option
        let row = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(col_w, 58.0));
        if !done {
            ui.painter().rect(row, th.r_set, th.s1, Stroke::new(1.0, th.line), StrokeKind::Inside);
            let (label, sub) = match self.mode {
                Mode::Install => (tx.autostart.to_string(), None),
                Mode::Uninstall => (tx.un_data.to_string(), Some(tx.un_data_sub)),
            };
            let sw = Rect::from_min_size(Pos2::new(row.right() - 16.0 - th.switch_w, row.center().y - th.switch_h / 2.0), Vec2::new(th.switch_w, th.switch_h));
            let tw = sw.left() - 12.0 - (row.left() + 16.0);
            let g1 = w::galley_trunc(ui, label, font(th.fs_body, W::Semibold), th.text, tw);
            match sub {
                Some(sub) => {
                    let g2 = w::galley_trunc(ui, sub, font(th.fs_small, W::Regular), th.muted, tw);
                    let (h1, h2) = (g1.size().y, g2.size().y);
                    let ty = row.center().y - (h1 + 2.0 + h2) / 2.0;
                    w::draw_galley(ui.painter(), Pos2::new(row.left() + 16.0, ty), g1);
                    w::draw_galley(ui.painter(), Pos2::new(row.left() + 16.0, ty + h1 + 2.0), g2);
                }
                None => {
                    w::text_at(ui, row.left() + 16.0, row.center().y, g1);
                }
            }
            let mut sui = ui.new_child(egui::UiBuilder::new().max_rect(sw));
            let on = match self.mode {
                Mode::Install => &mut self.autostart,
                Mode::Uninstall => &mut self.delete_data,
            };
            w::switch(&mut sui, on, !busy);
        }
        y = row.bottom() + 20.0;

        // buttons
        let bh = th.btn_lg_h;
        let mut clicked = false;
        match (self.mode, done) {
            (_, true) => {
                let r = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(col_w, bh));
                if Btn::new(tx.done).large().show_at(ui, r, ui.id().with("done")).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            (Mode::Install, false) => {
                let r = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(col_w, bh));
                let label = if busy { tx.setup_busy } else { tx.setup_install };
                let b = Btn::new(label).icon(icons::DOWNLOAD).primary().large().enabled(!busy && self.targets.is_some());
                clicked = b.show_at(ui, r, ui.id().with("install")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
            }
            (Mode::Uninstall, false) => {
                let gap = 8.0;
                let bw = (col_w - gap) / 2.0;
                let r1 = Rect::from_min_size(Pos2::new(x0, y), Vec2::new(bw, bh));
                let r2 = Rect::from_min_size(Pos2::new(x0 + bw + gap, y), Vec2::new(bw, bh));
                if Btn::new(tx.cancel).large().enabled(!busy).show_at(ui, r1, ui.id().with("cancel")).clicked() && !busy {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                let label = if busy { tx.un_busy } else { tx.un_btn };
                let b = Btn::new(label).icon(icons::TRASH).kind(Kind::Danger).large().enabled(!busy && self.targets.is_some());
                clicked = b.show_at(ui, r2, ui.id().with("uninstall")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
            }
        }
        y += bh + 14.0;
        if (clicked || (self.auto && self.frame == 12)) && !busy && !done && self.targets.is_some() {
            trace(&format!("setup {:?} start", self.mode));
            self.start();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !busy {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // one quiet line: what went wrong
        let msg = match &self.phase {
            Phase::Failed(e) => Some((fill(if self.mode == Mode::Install { tx.setup_failed } else { tx.un_failed }, &[("e", e)]), th.bad)),
            _ if self.targets.is_none() => Some((tx.un_test_only.to_string(), th.warn)),
            _ => None,
        };
        if let Some((m, c)) = msg {
            let g = w::galley_wrap(ui, m, font(th.fs_small, W::Regular), c, col_w);
            let gw = g.size().x;
            w::draw_galley(ui.painter(), Pos2::new(full.center().x - gw / 2.0, y), g);
        }
    }
}

impl eframe::App for SetupApp {
    fn clear_color(&self, _v: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.frame += 1;
        let ctx = ui.ctx().clone();
        if !self.hwnd_done {
            if let Some(h) = win::find_own_window(&ctx.input(|i| i.viewport().title.clone()).unwrap_or_default()) {
                win::window_attribs(h);
                self.hwnd_done = true;
            }
        }
        // background work finished?
        if let Phase::Busy(rx) = &self.phase {
            match rx.try_recv() {
                Ok(Ok(())) => {
                    trace(&format!("setup {:?} done", self.mode));
                    if self.mode == Mode::Install {
                        // the installed copy is starting; this one is done
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    self.phase = Phase::Done(Instant::now());
                }
                Ok(Err(e)) => {
                    trace(&format!("setup {:?} failed: {e}", self.mode));
                    self.phase = Phase::Failed(e);
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(50)),
            }
        }
        if let Phase::Done(at) = &self.phase {
            // the removal screen closes by itself
            if at.elapsed() > Duration::from_millis(1800) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        let full = ui.max_rect();
        self.body(ui, full);
        if self.auto && self.frame <= 12 {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        self.shot_step(&ctx);
    }
}

impl SetupApp {
    /// `--shot=setup|uninstall@<file>`: save the window as PNG, close.
    fn shot_step(&mut self, ctx: &egui::Context) {
        let Some((path, requested)) = self.shot.as_mut() else { return };
        ctx.request_repaint_after(Duration::from_millis(30));
        if !*requested && self.frame >= 20 {
            *requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            return;
        }
        let img = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        let Some(img) = img else { return };
        let (w, h) = (img.width(), img.height());
        let mut buf = Vec::with_capacity(w * h * 4);
        let bg = th().wall;
        for y in 0..h {
            for x in 0..w {
                // transparent corners over the screenshot background
                let c = img[(x, y)];
                let a = c.a() as f32 / 255.0;
                let mix = |f: u8, b: u8| (f as f32 + b as f32 * (1.0 - a)).round().min(255.0) as u8;
                buf.extend_from_slice(&[mix(c.r(), bg.r()), mix(c.g(), bg.g()), mix(c.b(), bg.b()), 255]);
            }
        }
        if let Some(p) = path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        match image::save_buffer(&*path, &buf, w as u32, h as u32, image::ExtendedColorType::Rgba8) {
            Ok(()) => eprintln!("[shot] saved {}", path.display()),
            Err(e) => eprintln!("[shot] save failed: {e}"),
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

/// `--shot=setup…` views for this module.
pub fn run_shot(view: &str, path: PathBuf) -> anyhow::Result<()> {
    let mode = if view.starts_with("uninstall") { Mode::Uninstall } else { Mode::Install };
    let t = Some(Targets::test(&std::env::temp_dir().join("huck-shot-targets")));
    run(mode, t, Some(path))
}
