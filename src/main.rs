#![cfg_attr(all(not(debug_assertions), not(feature = "console")), windows_subsystem = "windows")]

//! One exe, two roles: the service (default start, `--minimized`, autostart:
//! tray, network, scan, updater; no GL) and the UI process (`--ui`, started by
//! the service for the window and notifications). `--shot` renders sample views.

mod service;
mod tray;
mod ui;

use std::time::Duration;
use huck::update::{self, Updater};
use huck::{install, store, sys, Engine, Options};

fn arg_val(name: &str) -> Option<String> {
    let prefix = format!("--{name}=");
    std::env::args().find_map(|a| a.strip_prefix(&prefix).map(str::to_string))
}

fn has_flag(name: &str) -> bool {
    let flag = format!("--{name}");
    std::env::args().any(|a| a == flag)
}

fn main() -> anyhow::Result<()> {
    #[cfg(feature = "console")]
    unsafe {
        let _ = windows::Win32::System::Console::AttachConsole(windows::Win32::System::Console::ATTACH_PARENT_PROCESS);
    }
    // Screenshot mode: sample data, no service, no network, no tray, no instance lock.
    if let Some(spec) = arg_val("shot") {
        return ui::run_shot(spec);
    }
    sys::set_aumid();
    #[cfg(feature = "testhooks")]
    if let Some(path) = arg_val("inspect-lnk") {
        // test check of a shortcut the installer wrote: target, icon, AppUserModelID
        let s = install::read_shortcut(std::path::Path::new(&path))?;
        println!(
            "{}",
            serde_json::json!({
                "target": s.target, "args": s.args, "icon": s.icon, "icon_index": s.icon_index,
                "workdir": s.workdir, "description": s.description, "aumid": s.aumid,
            })
        );
        return Ok(());
    }
    // `--uninstall` (also from "Apps" in the Windows settings)
    if has_flag("uninstall") {
        return ui::run_uninstall();
    }
    // UI process: window and notifications for the running service.
    if has_flag("ui") {
        let res = ui::run_process(arg_val("service").and_then(|p| p.parse().ok()));
        if let Err(e) = &res {
            eprintln!("[huck] ui: {e:#}");
        }
        // the pipe thread may still wait; nothing else to clean up
        std::process::exit(if res.is_ok() { 0 } else { 1 });
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("huck-net")
        .build()?;

    let data_dir = store::data_dir();

    // Started by hand from outside the install folder (Downloads): offer to
    // install, unless this very exe is already running as the service.
    #[allow(unused_mut)]
    let mut interactive = !has_flag("minimized") && arg_val("after-update").is_none();
    #[cfg(feature = "testhooks")]
    {
        interactive &= arg_val("export-code").is_none();
    }
    if let (Some(t), Ok(exe)) = (install::Targets::current(), std::env::current_exe()) {
        if install::setup_wanted(&exe, &t, install::writes_allowed(&t), interactive) {
            let same = install::running_service(&data_dir).and_then(sys::process_image).is_some_and(|p| install::same_path(&p, &exe));
            if !same {
                drop(rt);
                return ui::run_setup(t);
            }
        }
    }

    #[cfg(feature = "testhooks")]
    if let Some(path) = arg_val("export-code") {
        // writes the invite code to a file so the two-instance test can pair without clicks
        let eng = Engine::open(Options::new(data_dir), rt.handle().clone())?;
        std::fs::write(path, eng.my_code())?;
        return Ok(());
    }

    // Started by a self-update: wait until the old process has let go of the
    // single-instance lock and the network identity.
    let after_update = arg_val("after-update").and_then(|p| p.parse::<u32>().ok());
    if let Some(pid) = after_update {
        sys::wait_process_exit(pid, Duration::from_secs(30));
    }
    let mut guard = sys::acquire_instance(&data_dir);
    if guard.is_none() && after_update.is_some() {
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(200));
            guard = sys::acquire_instance(&data_dir);
            if guard.is_some() {
                break;
            }
        }
    }
    let Some(_guard) = guard else {
        // already running for this data folder: bring that window forward
        sys::signal_show(&data_dir);
        return Ok(());
    };
    // first start after the rename: copy the data of the old name over
    if let Some(from) = store::legacy_data_dir() {
        match store::migrate_legacy(&from, &data_dir) {
            Ok(true) => eprintln!("[huck] took over data from {}", from.display()),
            Ok(false) => {}
            Err(e) => eprintln!("[huck] could not take over {}: {e}", from.display()),
        }
    }
    // `<exe>.old` from the last update; an installed copy keeps "Apps" current
    if let Ok(exe) = std::env::current_exe() {
        if let Some(t) = install::Targets::current().filter(install::writes_allowed) {
            if install::refresh_entry(&t, &exe, env!("CARGO_PKG_VERSION")) {
                eprintln!("[huck] uninstall entry now shows {}", env!("CARGO_PKG_VERSION"));
            }
        }
        update::cleanup_later(exe);
    }

    #[allow(unused_mut)]
    let mut opts = Options::new(data_dir);
    #[cfg(feature = "testhooks")]
    {
        // HUCK_AUTO_ACCEPT=1 accepts requests and offers without asking, =offers only offers (sender stays a stranger)
        let auto = std::env::var("HUCK_AUTO_ACCEPT").unwrap_or_default();
        opts.auto_accept = auto == "1" || auto == "offers";
        opts.auto_accept_requests = auto == "1";
    }
    let eng = Engine::open(opts, rt.handle().clone())?;
    // `--autostart=on|off`: the choice from the install screen
    if let Some(v) = arg_val("autostart") {
        let mut s = eng.with(|m| m.settings.clone());
        s.autostart = v == "on";
        eng.set_settings(s);
    }
    eng.start();
    let autostart = eng.with(|m| m.settings.autostart);
    let _ = sys::set_autostart(autostart);
    let upd = Updater::start(update::Config::for_app(), rt.handle().clone(), eng.with(|m| m.settings.auto_update));

    #[cfg(feature = "testhooks")]
    if let Ok(code) = std::env::var("HUCK_TEST_ADD") {
        // HUCK_TEST_ADD=<code> + HUCK_TEST_SEND=<file>: pair and send once online
        let e = eng.clone();
        let file = std::env::var("HUCK_TEST_SEND").ok();
        rt.spawn(async move { test_driver(e, code, file).await });
    }

    let res = service::run(eng.clone(), upd, rt.handle().clone(), !has_flag("minimized"));
    rt.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(4), eng.shutdown()).await;
    });
    rt.shutdown_timeout(Duration::from_secs(1));
    res
}

/// EICAR test string for the two-instance scan test (HUCK_TEST_EICAR=1),
/// built at runtime from reversed pieces so no file holds it.
#[cfg(feature = "testhooks")]
fn test_eicar() -> Vec<u8> {
    let parts = ["*H+H$!ELIF-TSET-SURIVITNA-", "DRADNATS-RACIE$}7)CC7)^P(45XZP", "\\4[PA@%P!O5X"];
    parts.concat().chars().rev().collect::<String>().into_bytes()
}

/// Drives the two-instance test (see HUCK_TEST_ADD above).
/// HUCK_TEST_STRANGER=1 sends right after the request went out (the receiver never accepts it),
/// HUCK_TEST_EICAR=1 sends the EICAR string from memory under the HUCK_TEST_SEND path,
/// HUCK_TEST_RESEND=<s> sends it once more after s seconds.
#[cfg(feature = "testhooks")]
async fn test_driver(eng: Engine, code: String, file: Option<String>) {
    use huck::model::{AddStatus, ContactKind};
    if !eng.wait_online(Duration::from_secs(60)).await {
        return;
    }
    let Ok((peer, _)) = huck::code::decode(&code) else { return };
    let pid = peer.to_string();
    for _ in 0..10 {
        eng.clear_add_status();
        eng.add_friend(&code);
        for _ in 0..600 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if !matches!(eng.with(|m| m.add_status.clone()), Some(AddStatus::Sending) | None) {
                break;
            }
        }
        if matches!(eng.with(|m| m.add_status.clone()), Some(AddStatus::Sent(_) | AddStatus::Friends(_))) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    let stranger = std::env::var("HUCK_TEST_STRANGER").as_deref() == Ok("1");
    for _ in 0..600 {
        if stranger || eng.with(|m| m.contact(&pid).map(|c| c.kind)) == Some(ContactKind::Friend) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if let Some(f) = file {
        let path = std::path::PathBuf::from(f);
        if std::env::var("HUCK_TEST_EICAR").as_deref() == Ok("1") {
            eng.add_test_blob(path.clone(), test_eicar());
        }
        eng.send_files(&pid, vec![path.clone()]);
        // HUCK_TEST_RESEND=<s>: send the same file again after s seconds (the
        // receiver's UI process is still up: warm notification timing)
        if let Some(s) = std::env::var("HUCK_TEST_RESEND").ok().and_then(|s| s.parse::<u64>().ok()) {
            tokio::time::sleep(Duration::from_secs(s)).await;
            eng.send_files(&pid, vec![path]);
        }
    }
}
