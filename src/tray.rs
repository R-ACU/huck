//! Tray icon of the service: left click opens the popup above the tray (send
//! without opening the app), right click shows Open Huck / Settings / Quit. Lives on the service's main thread, which runs the Win32
//! message loop the tray window needs (no winit, no GL).
//!
//! The glyph follows the taskbar: white ramp with volt block on a dark
//! taskbar, one dark color on a light one (`SystemUsesLightTheme`, read only),
//! at the exact small-icon size of the system scaling. A watcher thread
//! notices a theme switch and posts [`WM_THEME`] to the message loop.

use huck::art::TRAY_SIZES;
use huck::brand;
use huck::i18n::{fill, t};
use std::cell::Cell;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::core::w;
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER};
use windows::Win32::UI::WindowsAndMessaging::WM_APP;

/// Thread message to the service loop: the Windows theme changed.
pub const WM_THEME: u32 = WM_APP + 0x31;
/// Thread message to the service loop: the app language changed.
pub const WM_LANG: u32 = WM_APP + 0x32;

const PERSONALIZE: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");

pub struct Tray {
    icon: TrayIcon,
    light: Cell<bool>,
    open: MenuItem,
    settings: MenuItem,
    quit: MenuItem,
}

/// What the tray does on clicks (all called on the tray's thread).
pub struct Handlers {
    /// Left click, with the icon's rectangle (physical px: left, top, right, bottom).
    pub popup: Box<dyn Fn(Option<[i32; 4]>) + Send + Sync>,
    /// The mouse came onto the icon or a button went down on it: a click is
    /// likely, start the UI process now so the popup is up sooner.
    pub warm: Box<dyn Fn() + Send + Sync>,
    /// "Open Huck".
    pub show: Box<dyn Fn() + Send + Sync>,
    pub settings: Box<dyn Fn() + Send + Sync>,
    pub quit: Box<dyn Fn() + Send + Sync>,
}

fn rect_px(r: &tray_icon::Rect) -> Option<[i32; 4]> {
    let (x, y) = (r.position.x.round() as i32, r.position.y.round() as i32);
    let (w, h) = (r.size.width as i32, r.size.height as i32);
    (w > 0 && h > 0).then_some([x, y, x + w, y + h])
}

/// Is the taskbar light? Missing value (older Windows): dark.
fn light_taskbar() -> bool {
    use windows::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_DWORD};
    let mut v: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PERSONALIZE,
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut _),
            Some(&mut len),
        )
    };
    r.is_ok() && v == 1
}

/// Small-icon size of the system scaling (16 at 100 %, 28 at 175 %).
fn icon_px() -> u32 {
    use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
    use windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON;
    let px = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
    if px > 0 {
        px as u32
    } else {
        16
    }
}

fn icon(light: bool) -> Option<tray_icon::Icon> {
    let want = icon_px();
    // exact size, else the next larger one (Windows scales down cleanly)
    let i = TRAY_SIZES.iter().position(|&s| s >= want).unwrap_or(TRAY_SIZES.len() - 1);
    let png = if light { brand::TRAY_LIGHT[i] } else { brand::TRAY_DARK[i] };
    let img = image::load_from_memory(png).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    tray_icon::Icon::from_rgba(img.into_raw(), w, h).ok()
}

impl Tray {
    /// Menu texts in the current language ([`WM_LANG`]).
    pub fn relabel(&self) {
        self.open.set_text(fill(t().open_app, &[]));
        self.settings.set_text(t().settings);
        self.quit.set_text(t().tray_quit);
    }

    /// The icon's rectangle (physical px: left, top, right, bottom).
    pub fn rect(&self) -> Option<[i32; 4]> {
        self.icon.rect().as_ref().and_then(rect_px)
    }

    /// Re-read the theme and swap the glyph if it changed ([`WM_THEME`]).
    pub fn refresh(&self) {
        let light = light_taskbar();
        if light != self.light.get() {
            if let Some(i) = icon(light) {
                let _ = self.icon.set_icon(Some(i));
                self.light.set(light);
            }
        }
    }
}

/// Wait for changes under `Themes\Personalize` and tell thread `tid`.
fn watch_theme(tid: u32) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Registry::{RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, KEY_NOTIFY, KEY_READ, REG_NOTIFY_CHANGE_LAST_SET};
    use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;
    let _ = std::thread::Builder::new()
        .name("huck-theme".into())
        .stack_size(64 * 1024)
        .spawn(move || unsafe {
            let mut key = HKEY::default();
            if RegOpenKeyExW(HKEY_CURRENT_USER, PERSONALIZE, None, KEY_NOTIFY | KEY_READ, &mut key).is_err() {
                return;
            }
            // synchronous: returns once a value below the key was written
            while RegNotifyChangeKeyValue(key, false, REG_NOTIFY_CHANGE_LAST_SET, None, false).is_ok() {
                if PostThreadMessageW(tid, WM_THEME, WPARAM(0), LPARAM(0)).is_err() {
                    break;
                }
            }
            let _ = RegCloseKey(key);
        });
}

/// Must run on the thread that pumps Win32 messages.
pub fn create(h: Handlers) -> Option<Tray> {
    // real pixel sizes for the glyph and a sharp menu (the service has no other windows)
    unsafe {
        use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let menu = Menu::new();
    let open = MenuItem::new(fill(t().open_app, &[]), true, None);
    let settings = MenuItem::new(t().settings, true, None);
    let quit = MenuItem::new(t().tray_quit, true, None);
    menu.append(&open).ok()?;
    menu.append(&settings).ok()?;
    menu.append(&PredefinedMenuItem::separator()).ok()?;
    menu.append(&quit).ok()?;
    let open_id = open.id().clone();
    let settings_id = settings.id().clone();
    let quit_id = quit.id().clone();

    let light = light_taskbar();
    let tray = TrayIconBuilder::new()
        .with_tooltip(brand::APP_NAME)
        .with_icon(icon(light)?)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .ok()?;
    watch_theme(unsafe { windows::Win32::System::Threading::GetCurrentThreadId() });

    let Handlers { popup, warm, show, settings: on_settings, quit: on_quit } = h;
    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| match ev {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            rect,
            ..
        } => popup(rect_px(&rect)),
        TrayIconEvent::Enter { .. }
        | TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Down,
            ..
        } => warm(),
        _ => {}
    }));
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |ev: MenuEvent| {
        if ev.id == open_id {
            show();
        } else if ev.id == settings_id {
            on_settings();
        } else if ev.id == quit_id {
            on_quit();
        }
    })));
    Some(Tray {
        icon: tray,
        light: Cell::new(light),
        open,
        settings,
        quit,
    })
}
