//! User interface process (`--ui`): eframe/egui with the glow renderer (never
//! wgpu), frameless main window, notification windows. The service starts it on
//! demand; it shows what the service reports over the pipe (`link.rs`) and ends
//! when the service tells it to (window closed, no notification left).

pub mod app;
#[cfg(feature = "testhooks")]
pub mod dndtest;
pub mod icons;
pub mod link;
pub mod logo;
pub mod notify;
pub mod pane;
pub mod popup;
pub mod scanbox;
pub mod settings;
pub mod setup;
pub mod onboard;
pub mod shot;
pub mod sidebar;
pub mod stage;
pub mod theme;
pub mod w;
pub mod win;

use link::Link;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use huck::brand;

/// Cross-thread requests from the pipe thread.
#[derive(Default)]
pub struct Signals {
    /// The service said `Quit`, or the pipe broke.
    pub quit: AtomicBool,
}

pub struct UiOptions {
    /// Start hidden in the tray (autostart).
    pub minimized: bool,
    /// `--shot=<view>@<file.png>`.
    pub shot: Option<String>,
}

pub fn app_icon() -> Arc<egui::IconData> {
    static ICON: std::sync::OnceLock<Arc<egui::IconData>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| Arc::new(icon())).clone()
}

fn icon() -> egui::IconData {
    match image::load_from_memory(brand::ICON_PNG) {
        Ok(i) => {
            let i = i.to_rgba8();
            egui::IconData {
                width: i.width(),
                height: i.height(),
                rgba: i.into_raw(),
            }
        }
        Err(_) => egui::IconData::default(),
    }
}

/// `--ui`: connect to the service of this data folder and run until it says `Quit`.
pub fn run_process(service_pid: Option<u32>) -> anyhow::Result<()> {
    link::trace("start");
    let signals = Arc::new(Signals::default());
    let link = Link::connect(&huck::store::data_dir(), service_pid, signals.clone())?;
    run(
        link,
        UiOptions {
            minimized: true,
            shot: None,
        },
        signals,
    )
}

/// Install screen (huck.exe started outside the install folder).
pub fn run_setup(t: huck::install::Targets) -> anyhow::Result<()> {
    setup::run(setup::Mode::Install, Some(t), None)
}

/// `--uninstall`: confirm, then remove. A testhooks build without a test
/// install root only shows that it would not touch anything.
pub fn run_uninstall() -> anyhow::Result<()> {
    let t = huck::install::Targets::current().filter(huck::install::writes_allowed);
    setup::run(setup::Mode::Uninstall, t, None)
}

/// `--shot=<view>@<file.png>`: sample data, no service.
pub fn run_shot(spec: String) -> anyhow::Result<()> {
    let (view, path) = spec.split_once('@').unwrap_or((spec.as_str(), ""));
    if view == "setup" || view == "uninstall" {
        let path = if path.is_empty() { format!("shots/{view}.png") } else { path.to_string() };
        return setup::run_shot(view, std::path::PathBuf::from(path));
    }
    let signals = Arc::new(Signals::default());
    let link = Link::offline(shot::demo().model, shot::update_state(&spec), signals.clone());
    run(
        link,
        UiOptions {
            minimized: false,
            shot: Some(spec),
        },
        signals,
    )
}

fn run(link: Link, opts: UiOptions, signals: Arc<Signals>) -> anyhow::Result<()> {
    let size = opts
        .shot
        .as_deref()
        .map(shot::window_size)
        .unwrap_or(egui::Vec2::new(1000.0, 640.0));
    let vp = if opts.shot.is_some() {
        // screenshot mode: the root viewport is the window being captured
        egui::ViewportBuilder::default()
            .with_title(brand::APP_NAME)
            .with_inner_size(size)
            .with_decorations(false)
            .with_transparent(true)
            .with_position([80.0, 60.0])
            .with_icon(app_icon())
    } else {
        // Invisible 1x1 host window, off-screen and click-through. eframe only
        // creates new windows reliably from passes of a visible root (see AGENTS.md).
        egui::ViewportBuilder::default()
            .with_title(format!("{} host {}", brand::APP_NAME, std::process::id()))
            .with_inner_size([1.0, 1.0])
            .with_position([-20000.0, -20000.0])
            .with_decorations(false)
            .with_transparent(true)
            .with_taskbar(false)
            .with_resizable(false)
            .with_active(false)
            .with_mouse_passthrough(true)
            .with_icon(app_icon())
    };
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: vp,
        glow_options: eframe::egui_glow::GlowConfiguration {
            vsync: false,
            ..Default::default()
        },
        ..Default::default()
    };
    eframe::run_native(
        brand::APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(app::HuckApp::new(cc, link, opts, signals)) as Box<dyn eframe::App>)),
    )
    .map_err(|e| anyhow::anyhow!("eframe: {e:?}"))
}
