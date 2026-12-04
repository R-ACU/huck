//! Windows system glue: single instance per data folder, "show window" signal,
//! autostart (HKCU Run), shell open, language, file moves without overwrite.

use std::path::{Path, PathBuf};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
    INFINITE,
};

/// Short stable hash of the data folder, so every folder gets its own lock and pipe.
pub fn dir_key(data_dir: &Path) -> String {
    short_hash(&data_dir.to_string_lossy().to_lowercase())
}

/// FNV-1a, 16 hex digits (names of kernel objects, not security).
pub fn short_hash(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Holds the named mutex for the lifetime of the process.
pub struct InstanceGuard(HANDLE);

// SAFETY: a kernel handle is just an opaque value; we only close it on drop.
unsafe impl Send for InstanceGuard {}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// `Some` for the first instance on this data folder, `None` if one is running.
pub fn acquire_instance(data_dir: &Path) -> Option<InstanceGuard> {
    let name = HSTRING::from(format!("Local\\{}.Instance.{}", crate::brand::APP_NAME, dir_key(data_dir)));
    unsafe {
        let h = CreateMutexW(None, false, PCWSTR(name.as_ptr())).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(h);
            return None;
        }
        Some(InstanceGuard(h))
    }
}

fn show_event_name(data_dir: &Path) -> HSTRING {
    HSTRING::from(format!("Local\\{}.Show.{}", crate::brand::APP_NAME, dir_key(data_dir)))
}

/// Ask the running instance to bring its window to the front. We were just
/// started by the user, so we may hand the foreground right on to it.
pub fn signal_show(data_dir: &Path) {
    let name = show_event_name(data_dir);
    allow_foreground(None);
    unsafe {
        if let Ok(h) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr())) {
            let _ = SetEvent(h);
            let _ = CloseHandle(h);
        }
    }
}

/// Spawn a thread that calls `on_show` whenever a second start signals us.
pub fn listen_show(data_dir: &Path, on_show: impl Fn() + Send + 'static) {
    listen_event(show_event_name(data_dir), "huck-show", on_show);
}

fn quit_event_name(data_dir: &Path) -> HSTRING {
    HSTRING::from(format!("Local\\{}.Quit.{}", crate::brand::APP_NAME, dir_key(data_dir)))
}

/// Ask the service on `data_dir` to quit (installer, uninstaller). Services
/// before this signal existed do not listen; see `install::stop_service`.
pub fn signal_quit(data_dir: &Path) {
    let name = quit_event_name(data_dir);
    unsafe {
        if let Ok(h) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr())) {
            let _ = SetEvent(h);
            let _ = CloseHandle(h);
        }
    }
}

/// Spawn a thread that calls `on_quit` when the installer or uninstaller asks.
pub fn listen_quit(data_dir: &Path, on_quit: impl Fn() + Send + 'static) {
    listen_event(quit_event_name(data_dir), "huck-quit", on_quit);
}

fn listen_event(name: HSTRING, thread: &str, f: impl Fn() + Send + 'static) {
    let h = unsafe { CreateEventW(None, false, false, PCWSTR(name.as_ptr())) };
    let Ok(h) = h else { return };
    let raw = h.0 as usize;
    std::thread::Builder::new()
        .name(thread.into())
        .stack_size(64 * 1024)
        .spawn(move || loop {
            let h = HANDLE(raw as *mut _);
            let r = unsafe { WaitForSingleObject(h, INFINITE) };
            if r.0 != 0 {
                break;
            }
            f();
        })
        .ok();
}

/// Full path of the exe of process `pid`.
pub fn process_image(pid: u32) -> Option<PathBuf> {
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
}

/// End process `pid` right away (a service that did not quit when asked).
pub fn terminate(pid: u32) {
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(h, 1);
            let _ = CloseHandle(h);
        }
    }
}

/// Our AppUserModelID (also in the Start menu shortcut), so taskbar buttons,
/// pins and the shortcut belong together.
pub fn set_aumid() {
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(crate::brand::AUMID));
    }
}

/// Let `pid` (or any process for `None`) take the foreground: the service got the
/// tray click or the second start, the UI process opens the window.
pub fn allow_foreground(pid: Option<u32>) {
    use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
    unsafe {
        let _ = AllowSetForegroundWindow(pid.unwrap_or(ASFW_ANY));
    }
}

/// Wait until process `pid` has exited (after a self-update the new process
/// waits for the old one). `true` if it is gone, `false` on timeout.
pub fn wait_process_exit(pid: u32, timeout: std::time::Duration) -> bool {
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
    unsafe {
        // cannot open: already gone (or never existed)
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return true };
        let r = WaitForSingleObject(h, timeout.as_millis().min(u32::MAX as u128) as u32);
        let _ = CloseHandle(h);
        r == WAIT_OBJECT_0
    }
}

/// Open a file or folder with its default handler.
pub fn open_path(p: &Path) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let file = HSTRING::from(p.as_os_str());
    unsafe {
        ShellExecuteW(None, &HSTRING::from("open"), &file, None, None, SW_SHOWNORMAL);
    }
}

/// Open a web page in the default browser.
pub fn open_url(url: &str) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    unsafe {
        ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL);
    }
}

/// Open Explorer with the file selected (or the folder itself if it is one).
pub fn show_in_folder(p: &Path) {
    if p.is_dir() {
        open_path(p);
        return;
    }
    let _ = std::process::Command::new("explorer.exe")
        .arg(format!("/select,{}", p.display()))
        .spawn();
}

/// Move without overwriting; works across volumes. Fails if `dst` exists.
/// A plain rename comes first: it never opens the file, so it also works for
/// files Windows Defender's real-time protection blocks (error 225). Only a
/// move to another volume copies.
pub fn move_no_replace(src: &Path, dst: &Path) -> std::io::Result<()> {
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS, MOVEFILE_COPY_ALLOWED, MOVEFILE_WRITE_THROUGH};
    const ERROR_NOT_SAME_DEVICE: i32 = 17;
    let s = HSTRING::from(src.as_os_str());
    let d = HSTRING::from(dst.as_os_str());
    let err = |e: windows::core::Error| std::io::Error::from_raw_os_error(e.code().0 & 0xffff);
    match unsafe { MoveFileExW(&s, &d, MOVE_FILE_FLAGS(0)) }.map_err(err) {
        Err(e) if e.raw_os_error() == Some(ERROR_NOT_SAME_DEVICE) => {
            unsafe { MoveFileExW(&s, &d, MOVEFILE_COPY_ALLOWED | MOVEFILE_WRITE_THROUGH) }.map_err(err)
        }
        r => r,
    }
}

/// Rename a file or folder; fails if `dst` exists. No copying: between drives
/// this fails with `ERROR_NOT_SAME_DEVICE` (17).
pub fn rename_no_replace(src: &Path, dst: &Path) -> std::io::Result<()> {
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};
    let s = HSTRING::from(src.as_os_str());
    let d = HSTRING::from(dst.as_os_str());
    unsafe { MoveFileExW(&s, &d, MOVE_FILE_FLAGS(0)) }.map_err(|e| std::io::Error::from_raw_os_error(e.code().0 & 0xffff))
}

/// Autostart may only touch the registry where `install::writes_allowed`
/// says so: a release build on the real data folder, or a testhooks build with
/// redirected targets (`HUCK_TEST_INSTALL_ROOT`). Debug builds and test
/// instances (`HUCK_DATA_DIR`) never write the real `Run` key.
pub fn autostart_allowed() -> bool {
    crate::install::Targets::current().is_some_and(|t| crate::install::writes_allowed(&t))
}

/// Write or remove `HKCU\...\Run\Huck = "<exe>" --minimized` (the running
/// exe; for an installed app that is the installed one). Writing it also
/// removes the old `Toss` entry, so the renamed app never starts twice.
pub fn set_autostart(on: bool) -> std::io::Result<()> {
    let Some(t) = crate::install::Targets::current().filter(crate::install::writes_allowed) else {
        return Ok(());
    };
    if on {
        let exe: PathBuf = std::env::current_exe()?;
        crate::install::set_run(&t, Some(&exe))
    } else {
        crate::install::set_run(&t, None)
    }
}

/// Current clipboard text (for the "Paste" button in the add-friend dialog).
pub fn clipboard_text() -> Option<String> {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    unsafe {
        OpenClipboard(None).ok()?;
        let out = (|| {
            let h = GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?;
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *p.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            let _ = GlobalUnlock(g);
            Some(s)
        })();
        let _ = CloseClipboard();
        out
    }
}
