//! Brand in one place: app name, data folder name, icons, update source.
//! Renaming the app means changing this file, the SVGs in `assets/brand` and
//! rerunning `cargo run --bin huck-brand`.

/// Shown in window titles, tray tooltip, notifications, autostart entry.
pub const APP_NAME: &str = "Huck";

/// Folder under `%APPDATA%` and default subfolder under `Downloads`.
pub const DATA_DIR_NAME: &str = APP_NAME;

/// Former working name: its data folder is copied over on the first start
/// (`store::migrate_legacy`), its autostart entry removed when ours is set.
pub const LEGACY_NAME: &str = "Toss";

/// App icon (window) as PNG: the volt tile from `assets/brand/huck-icon.svg`.
/// The exe icon is `assets/icon.ico` (build.rs). Both come from `huck-brand`.
pub const ICON_PNG: &[u8] = include_bytes!("../assets/icon-64.png");

/// Tray glyph for a dark taskbar, one PNG per size in `art::TRAY_SIZES`.
pub const TRAY_DARK: [&[u8]; 8] = [
    include_bytes!("../assets/brand/tray-dark-16.png"),
    include_bytes!("../assets/brand/tray-dark-20.png"),
    include_bytes!("../assets/brand/tray-dark-24.png"),
    include_bytes!("../assets/brand/tray-dark-28.png"),
    include_bytes!("../assets/brand/tray-dark-32.png"),
    include_bytes!("../assets/brand/tray-dark-36.png"),
    include_bytes!("../assets/brand/tray-dark-40.png"),
    include_bytes!("../assets/brand/tray-dark-48.png"),
];
/// Tray glyph for a light taskbar.
pub const TRAY_LIGHT: [&[u8]; 8] = [
    include_bytes!("../assets/brand/tray-light-16.png"),
    include_bytes!("../assets/brand/tray-light-20.png"),
    include_bytes!("../assets/brand/tray-light-24.png"),
    include_bytes!("../assets/brand/tray-light-28.png"),
    include_bytes!("../assets/brand/tray-light-32.png"),
    include_bytes!("../assets/brand/tray-light-36.png"),
    include_bytes!("../assets/brand/tray-light-40.png"),
    include_bytes!("../assets/brand/tray-light-48.png"),
];

// ---- self-update (GitHub Releases, see update.rs)

/// GitHub owner and repository the app looks for releases in (the repository
/// carries the new name Huck already; app name and look follow separately).
/// Installed apps keep asking the values they were built with (GitHub forwards
/// renamed repositories).
pub const UPDATE_OWNER: &str = "R-ACU";
pub const UPDATE_REPO: &str = "huck";

/// Release asset the updater downloads, plus `<asset>.sig` next to it.
/// Installed apps look for exactly this name: keep uploading it under it.
pub const UPDATE_ASSET: &str = "huck.exe";

/// Ed25519 public key (hex) that every update must be signed with. The private
/// half lives outside the project (see AGENTS.md); without it there are no updates.
pub const UPDATE_PUBLIC_KEY: &str = "69a9c7e364e1e8322b4313d06bd938685ab64b9c779067df9e202cd80d777b5a";

// ---- installation (see install.rs)

/// AppUserModelID: set by every Huck process and stored in the Start menu
/// shortcut, so taskbar, pinning and the shortcut belong together.
pub const AUMID: &str = "RACU.Huck";

/// Publisher in "Apps" (Windows settings) and CompanyName in the exe.
pub const PUBLISHER: &str = "R-ACU";

/// Folder under `%LOCALAPPDATA%\Programs`, name of the Start menu shortcut
/// (`<name>.lnk`) and of the uninstall entry.
pub const INSTALL_NAME: &str = APP_NAME;

/// Second release asset with the same bytes as [`UPDATE_ASSET`]: the file
/// people download by hand. Updates keep using `UPDATE_ASSET`.
pub const SETUP_ASSET: &str = "Huck-Setup.exe";
