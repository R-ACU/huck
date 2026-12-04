//! Per-user installation without admin rights.
//!
//! `huck.exe` started from anywhere else (Downloads) offers to install itself:
//! the exe is copied to `%LOCALAPPDATA%\Programs\Huck\huck.exe` (writable, so
//! the updater can swap it), a Start menu shortcut `Huck.lnk` with the app's
//! AppUserModelID is created and an uninstall entry under
//! `HKCU\...\Uninstall\Huck` makes it show up in "Apps" in the Windows
//! settings. `huck.exe --uninstall` removes all of that again; a running exe
//! deletes itself through a short `cmd` loop after it has exited.
//!
//! Every target lives in [`Targets`]. Release builds always use the real
//! places. Builds with the `testhooks` feature never do: they only install
//! when `HUCK_TEST_INSTALL_ROOT` names a folder below `%TEMP%`, and then
//! programs folder, Start menu folder, uninstall entry and autostart value all
//! point below that folder and `HKCU\Software\HuckTest\<hash>`.

use crate::brand;
use std::io;
use std::path::{Path, PathBuf};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER};

/// File name of the installed exe (same as the update asset).
pub const EXE_NAME: &str = "huck.exe";
const UNINSTALL_BASE: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Parent of every redirected registry key of a test install.
pub const TEST_KEY_BASE: &str = r"Software\HuckTest";
/// Value name of the autostart entry.
pub const RUN_VALUE: &str = brand::APP_NAME;

/// Where an installation goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Targets {
    /// `%LOCALAPPDATA%\Programs\Huck`.
    pub program_dir: PathBuf,
    /// `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Huck.lnk`.
    pub lnk: PathBuf,
    /// Below HKCU: the uninstall entry.
    pub uninstall_key: String,
    /// Below HKCU: the key holding the autostart value.
    pub run_key: String,
    /// Redirected to throwaway places (testhooks build with `HUCK_TEST_INSTALL_ROOT`).
    pub test: bool,
}

impl Targets {
    /// The real places, given the user's programs and Start menu folders.
    pub fn real(user_programs: &Path, start_menu_programs: &Path) -> Self {
        Self {
            program_dir: user_programs.join(brand::INSTALL_NAME),
            lnk: start_menu_programs.join(format!("{}.lnk", brand::INSTALL_NAME)),
            uninstall_key: format!(r"{UNINSTALL_BASE}\{}", brand::INSTALL_NAME),
            run_key: RUN_KEY.to_string(),
            test: false,
        }
    }

    /// Everything below `root` and `HKCU\Software\HuckTest\<hash of root>`.
    pub fn test(root: &Path) -> Self {
        let key = format!(r"{TEST_KEY_BASE}\{}", crate::sys::short_hash(&root.to_string_lossy().to_lowercase()));
        Self {
            program_dir: root.join("Programs").join(brand::INSTALL_NAME),
            lnk: root.join("StartMenu").join("Programs").join(format!("{}.lnk", brand::INSTALL_NAME)),
            uninstall_key: format!(r"{key}\Uninstall\{}", brand::INSTALL_NAME),
            run_key: format!(r"{key}\Run"),
            test: true,
        }
    }

    /// Path choice. `testhooks`: only a valid test root (absolute, below
    /// `temp`) gives targets, never the real places. Otherwise the real ones.
    pub fn choose(testhooks: bool, test_root: Option<PathBuf>, temp: &Path, real: impl FnOnce() -> Option<Targets>) -> Option<Targets> {
        if testhooks {
            let root = test_root.filter(|r| r.is_absolute() && is_below(r, temp))?;
            return Some(Self::test(&root));
        }
        real()
    }

    /// Targets of this build (see [`Targets::choose`]).
    pub fn current() -> Option<Targets> {
        // the variable is only read by test builds (release.ps1 rejects an exe containing it)
        #[cfg(feature = "testhooks")]
        let root = std::env::var_os("HUCK_TEST_INSTALL_ROOT").filter(|v| !v.is_empty()).map(PathBuf::from);
        #[cfg(not(feature = "testhooks"))]
        let root = None;
        Self::choose(cfg!(feature = "testhooks"), root, &std::env::temp_dir(), real_from_system)
    }

    /// The installed exe.
    pub fn exe(&self) -> PathBuf {
        self.program_dir.join(EXE_NAME)
    }
}

/// The real places from the shell (known folders), with the usual fallbacks.
fn real_from_system() -> Option<Targets> {
    use windows::Win32::UI::Shell::{FOLDERID_Programs, FOLDERID_UserProgramFiles};
    let programs = known_folder(&FOLDERID_UserProgramFiles).or_else(|| dirs::data_local_dir().map(|d| d.join("Programs")))?;
    let start = known_folder(&FOLDERID_Programs)
        .or_else(|| dirs::config_dir().map(|d| d.join(r"Microsoft\Windows\Start Menu\Programs")))?;
    Some(Targets::real(&programs, &start))
}

fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_CREATE};
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_CREATE, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty()).map(PathBuf::from)
    }
}

/// Lowercase string form for comparing Windows paths (no file system access).
fn norm(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\").to_lowercase();
    let s = s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s);
    s.trim_end_matches('\\').to_string()
}

/// Same file, ignoring case and `\\?\`; resolves through the file system when both exist.
pub fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => norm(&x) == norm(&y),
        _ => norm(a) == norm(b),
    }
}

/// `p` lies strictly inside `dir`.
pub fn is_below(p: &Path, dir: &Path) -> bool {
    let (p, d) = (norm(p), norm(dir));
    p.len() > d.len() + 1 && p.starts_with(&d) && p.as_bytes()[d.len()] == b'\\'
}

/// Should a start of `exe` show the install screen? Only interactive starts
/// (`interactive`: no `--minimized`, no `--after-update`), only where this
/// build may install (`allowed`), and only from outside the install folder.
pub fn setup_wanted(exe: &Path, t: &Targets, allowed: bool, interactive: bool) -> bool {
    allowed && interactive && !same_path(exe, &t.exe())
}

/// May this build install, uninstall and write autostart to `t`? Test targets
/// only with a test data folder (`HUCK_DATA_DIR`), so a test run can never
/// stop the real Huck; the real places only from a release build on the real
/// data folder.
pub fn writes_allowed(t: &Targets) -> bool {
    let custom = crate::store::custom_data_dir().is_some();
    if t.test {
        custom
    } else {
        !cfg!(debug_assertions) && !custom
    }
}

// ===================================================================== registry

fn hs(s: &str) -> HSTRING {
    HSTRING::from(s)
}

fn werr(e: windows::Win32::Foundation::WIN32_ERROR) -> io::Result<()> {
    if e.is_ok() {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(e.0 as i32))
    }
}

pub fn reg_set_sz(key: &str, name: &str, value: &str) -> io::Result<()> {
    use windows::Win32::System::Registry::{RegSetKeyValueW, REG_SZ};
    let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    werr(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &hs(key), &hs(name), REG_SZ.0, Some(wide.as_ptr() as *const _), (wide.len() * 2) as u32) })
}

pub fn reg_set_dword(key: &str, name: &str, value: u32) -> io::Result<()> {
    use windows::Win32::System::Registry::{RegSetKeyValueW, REG_DWORD};
    werr(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &hs(key), &hs(name), REG_DWORD.0, Some(&value as *const u32 as *const _), 4) })
}

pub fn reg_get_sz(key: &str, name: &str) -> Option<String> {
    use windows::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};
    let mut len = 0u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, &hs(key), &hs(name), RRF_RT_REG_SZ, None, None, Some(&mut len)).ok().ok()?;
        let mut buf = vec![0u16; (len as usize).div_ceil(2).max(1)];
        RegGetValueW(HKEY_CURRENT_USER, &hs(key), &hs(name), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut len)).ok().ok()?;
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]))
    }
}

pub fn reg_get_dword(key: &str, name: &str) -> Option<u32> {
    use windows::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_DWORD};
    let mut v = 0u32;
    let mut len = 4u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &hs(key), &hs(name), RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut _), Some(&mut len)) }
        .ok()
        .ok()?;
    Some(v)
}

pub fn reg_key_exists(key: &str) -> bool {
    use windows::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, KEY_READ};
    let mut h = HKEY::default();
    let ok = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &hs(key), None, KEY_READ, &mut h) }.is_ok();
    if ok {
        unsafe {
            let _ = RegCloseKey(h);
        }
    }
    ok
}

/// Delete a key with everything below it; a missing key is fine.
pub fn reg_delete_tree(key: &str) -> io::Result<()> {
    use windows::Win32::System::Registry::RegDeleteTreeW;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    let r = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &hs(key)) };
    if r.0 == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    werr(r)?;
    use windows::Win32::System::Registry::RegDeleteKeyW;
    let r = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &hs(key)) };
    if r.0 == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        werr(r)
    }
}

/// Delete a key only if it has no subkeys (`RegDeleteKeyW`); errors ignored.
pub fn reg_delete_if_empty(key: &str) {
    use windows::Win32::System::Registry::RegDeleteKeyW;
    let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &hs(key)) };
}

/// Delete one value; a missing value or key is fine.
pub fn reg_delete_value(key: &str, name: &str) -> io::Result<()> {
    use windows::Win32::System::Registry::RegDeleteKeyValueW;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &hs(key), &hs(name)) };
    if r.0 == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        werr(r)
    }
}

// ===================================================================== autostart

/// Write or remove `<run_key>\Huck = "<exe>" --minimized`.
pub fn set_run(t: &Targets, exe: Option<&Path>) -> io::Result<()> {
    match exe {
        Some(exe) => {
            reg_set_sz(&t.run_key, RUN_VALUE, &format!("\"{}\" --minimized", exe.display()))?;
            if !t.test {
                // the entry of the former working name, so the app never starts twice
                let _ = reg_delete_value(&t.run_key, brand::LEGACY_NAME);
            }
            Ok(())
        }
        None => reg_delete_value(&t.run_key, RUN_VALUE),
    }
}

// ===================================================================== shortcut

/// What a `.lnk` holds (read back for checks).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub target: PathBuf,
    pub args: String,
    pub icon: PathBuf,
    pub icon_index: i32,
    pub workdir: PathBuf,
    pub description: String,
    pub aumid: Option<String>,
}

/// Run `f` on a fresh thread with COM (STA) initialized: the shell link
/// objects need COM, and the caller's thread may own a different apartment.
fn with_com<T: Send + 'static>(f: impl FnOnce() -> windows::core::Result<T> + Send + 'static) -> io::Result<T> {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    std::thread::spawn(move || unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let r = f();
        if hr.is_ok() {
            CoUninitialize();
        }
        r
    })
    .join()
    .map_err(|_| io::Error::other("COM thread panicked"))?
    .map_err(|e| io::Error::other(e.to_string()))
}

/// Create (or replace) a shortcut to `exe` with its own icon and `aumid`.
pub fn create_shortcut(lnk: &Path, exe: &Path, aumid: &str, description: &str) -> io::Result<()> {
    if let Some(d) = lnk.parent() {
        std::fs::create_dir_all(d)?;
    }
    let (lnk, exe, aumid, description) = (lnk.to_path_buf(), exe.to_path_buf(), aumid.to_string(), description.to_string());
    with_com(move || unsafe {
        use windows::core::Interface;
        use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
        use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
        use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe.as_os_str()))?;
        link.SetArguments(&HSTRING::new())?;
        if let Some(d) = exe.parent() {
            link.SetWorkingDirectory(&HSTRING::from(d.as_os_str()))?;
        }
        link.SetIconLocation(&HSTRING::from(exe.as_os_str()), 0)?;
        link.SetDescription(&HSTRING::from(description.as_str()))?;
        let store: IPropertyStore = link.cast()?;
        let pv = lpwstr_variant(&aumid)?;
        let r = store.SetValue(&PKEY_AppUserModel_ID, &pv);
        let mut pv = pv;
        let _ = windows::Win32::System::Com::StructuredStorage::PropVariantClear(&mut pv);
        r?;
        store.Commit()?;
        let file: IPersistFile = link.cast()?;
        file.Save(&HSTRING::from(lnk.as_os_str()), true)?;
        Ok(())
    })
}

/// A `VT_LPWSTR` PROPVARIANT owning a CoTaskMem copy of `s` (free with `PropVariantClear`).
unsafe fn lpwstr_variant(s: &str) -> windows::core::Result<windows::Win32::System::Com::StructuredStorage::PROPVARIANT> {
    use windows::Win32::System::Com::CoTaskMemAlloc;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Variant::VT_LPWSTR;
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let p = unsafe { CoTaskMemAlloc(wide.len() * 2) } as *mut u16;
    if p.is_null() {
        return Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x8007000Eu32 as i32)));
    }
    unsafe { std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len()) };
    let mut pv = PROPVARIANT::default();
    unsafe {
        let inner = &mut *pv.Anonymous.Anonymous;
        inner.vt = VT_LPWSTR;
        inner.Anonymous.pwszVal = windows::core::PWSTR(p);
    }
    Ok(pv)
}

/// Read a shortcut back (target, icon, AppUserModelID).
pub fn read_shortcut(lnk: &Path) -> io::Result<Shortcut> {
    let lnk = lnk.to_path_buf();
    with_com(move || unsafe {
        use windows::core::Interface;
        use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
        use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
        use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
        use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let file: IPersistFile = link.cast()?;
        file.Load(&HSTRING::from(lnk.as_os_str()), STGM_READ)?;
        let s = |buf: &[u16]| {
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..n])
        };
        let mut buf = [0u16; 1024];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0)?;
        let target = PathBuf::from(s(&buf));
        let mut args = [0u16; 1024];
        link.GetArguments(&mut args)?;
        let mut icon = [0u16; 1024];
        let mut idx = 0i32;
        link.GetIconLocation(&mut icon, &mut idx)?;
        let mut wd = [0u16; 1024];
        link.GetWorkingDirectory(&mut wd)?;
        let mut desc = [0u16; 1024];
        link.GetDescription(&mut desc)?;
        let store: IPropertyStore = link.cast()?;
        let mut pv = store.GetValue(&PKEY_AppUserModel_ID)?;
        let aumid = match PropVariantToStringAlloc(&pv) {
            Ok(p) => {
                let v = p.to_string().ok();
                CoTaskMemFree(Some(p.0 as *const _));
                v.filter(|v| !v.is_empty())
            }
            Err(_) => None,
        };
        let _ = PropVariantClear(&mut pv);
        Ok(Shortcut {
            target,
            args: s(&args),
            icon: PathBuf::from(s(&icon)),
            icon_index: idx,
            workdir: PathBuf::from(s(&wd)),
            description: s(&desc),
            aumid,
        })
    })
}

// ===================================================================== install

/// Copy `src` over `dst` even if `dst` is still mapped by a process that just
/// ended: write `<dst>.new`, move the old file aside (a running exe can be
/// renamed, not overwritten), then move the new one in.
fn place_exe(src: &Path, dst: &Path) -> io::Result<()> {
    let new = with_suffix(dst, ".new");
    let old = with_suffix(dst, ".old");
    let _ = std::fs::remove_file(&new);
    std::fs::copy(src, &new)?;
    if dst.exists() {
        let mut gone = false;
        for _ in 0..25 {
            if std::fs::remove_file(dst).is_ok() {
                gone = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        if !gone {
            let _ = std::fs::remove_file(&old);
            if let Err(e) = std::fs::rename(dst, &old) {
                let _ = std::fs::remove_file(&new);
                return Err(e);
            }
        }
    }
    if let Err(e) = std::fs::rename(&new, dst) {
        let _ = std::fs::rename(&old, dst);
        return Err(e);
    }
    Ok(())
}

pub fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Install `src` (the running exe) to `t`: copy, shortcut, uninstall entry.
/// Returns the installed exe. A running Huck must have been stopped before.
pub fn install(src: &Path, t: &Targets, version: &str) -> io::Result<PathBuf> {
    std::fs::create_dir_all(&t.program_dir)?;
    let exe = t.exe();
    if !same_path(src, &exe) {
        place_exe(src, &exe)?;
    }
    create_shortcut(&t.lnk, &exe, brand::AUMID, brand::APP_NAME)?;
    write_uninstall_entry(t, &exe, version)?;
    Ok(exe)
}

/// `HKCU\...\Uninstall\Huck`: what "Apps" in the Windows settings shows.
pub fn write_uninstall_entry(t: &Targets, exe: &Path, version: &str) -> io::Result<()> {
    let k = &t.uninstall_key;
    let size_kb = std::fs::metadata(exe).map(|m| m.len().div_ceil(1024)).unwrap_or(0).min(u32::MAX as u64) as u32;
    reg_set_sz(k, "DisplayName", brand::APP_NAME)?;
    reg_set_sz(k, "DisplayIcon", &format!("{},0", exe.display()))?;
    reg_set_sz(k, "DisplayVersion", version)?;
    reg_set_sz(k, "Publisher", brand::PUBLISHER)?;
    reg_set_sz(k, "InstallLocation", &t.program_dir.display().to_string())?;
    reg_set_sz(k, "UninstallString", &format!("\"{}\" --uninstall", exe.display()))?;
    reg_set_sz(k, "InstallDate", &chrono::Local::now().format("%Y%m%d").to_string())?;
    reg_set_dword(k, "EstimatedSize", size_kb)?;
    reg_set_dword(k, "NoModify", 1)?;
    reg_set_dword(k, "NoRepair", 1)?;
    Ok(())
}

/// The installed exe starts (after an update, too): keep `DisplayVersion`
/// and the size current. Only when this exe is the installed one and the
/// entry exists. Returns true if something was written.
pub fn refresh_entry(t: &Targets, exe: &Path, version: &str) -> bool {
    if !same_path(exe, &t.exe()) || !reg_key_exists(&t.uninstall_key) {
        return false;
    }
    if reg_get_sz(&t.uninstall_key, "DisplayVersion").as_deref() == Some(version) {
        return false;
    }
    let _ = reg_set_sz(&t.uninstall_key, "DisplayVersion", version);
    if let Ok(m) = std::fs::metadata(exe) {
        let _ = reg_set_dword(&t.uninstall_key, "EstimatedSize", m.len().div_ceil(1024).min(u32::MAX as u64) as u32);
    }
    true
}

// ===================================================================== uninstall

/// What [`remove`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Removal {
    /// Files deleted right away.
    pub deleted: Vec<PathBuf>,
    /// The running exe: deleted by a `cmd` loop once this process has exited.
    pub scheduled: Option<PathBuf>,
    /// The programs folder is gone (or will be, with `scheduled`).
    pub dir_removed: bool,
    pub errors: Vec<String>,
}

/// Remove shortcut, autostart value, uninstall entry and the programs folder.
/// `running`: the exe of this process; if it lies in the programs folder it
/// is deleted after exit (see [`schedule_delete`]). Only files Huck puts
/// there are removed; a folder with anything else in it stays.
pub fn remove(t: &Targets, running: Option<&Path>) -> Removal {
    let mut r = Removal::default();
    if let Err(e) = std::fs::remove_file(&t.lnk) {
        if e.kind() != io::ErrorKind::NotFound {
            r.errors.push(r_err("shortcut", e));
        }
    }
    if let Err(e) = reg_delete_value(&t.run_key, RUN_VALUE) {
        r.errors.push(r_err("autostart", e));
    }
    if let Err(e) = reg_delete_tree(&t.uninstall_key) {
        r.errors.push(r_err("uninstall entry", e));
    }
    let exe = t.exe();
    let mut later = None;
    for f in [with_suffix(&exe, ".old"), with_suffix(&exe, ".new"), exe.clone()] {
        if !f.exists() {
            continue;
        }
        if running.is_some_and(|run| same_path(run, &f)) {
            later = Some(f);
            continue;
        }
        match std::fs::remove_file(&f) {
            Ok(()) => r.deleted.push(f),
            Err(e) => {
                // still mapped by a process that just ended: try once more, then later
                std::thread::sleep(std::time::Duration::from_millis(500));
                match std::fs::remove_file(&f) {
                    Ok(()) => r.deleted.push(f),
                    Err(_) => {
                        r.errors.push(r_err("exe", e));
                        later = later.or(Some(f));
                    }
                }
            }
        }
    }
    if let Some(f) = later {
        match schedule_delete(&f, &t.program_dir) {
            Ok(()) => {
                r.scheduled = Some(f);
                r.dir_removed = true;
            }
            Err(e) => r.errors.push(r_err("delete later", e)),
        }
    } else {
        r.dir_removed = match std::fs::remove_dir(&t.program_dir) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => true,
            Err(_) => false,
        };
    }
    r
}

fn r_err(what: &str, e: io::Error) -> String {
    format!("{what}: {e}")
}

/// Delete `file` once it is no longer in use, then the folder `dir` if it is
/// empty: a hidden `cmd` tries every second for about 20 s. Used for the
/// running exe (Windows keeps a running exe locked). `dir` is never removed
/// recursively.
pub fn schedule_delete(file: &Path, dir: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let f = file.display().to_string();
    let d = dir.display().to_string();
    if f.contains('"') || d.contains('"') || f.contains('%') || d.contains('%') {
        return Err(io::Error::other("unexpected characters in path"));
    }
    let script = format!(
        r#"for /l %i in (1,1,20) do @(if exist "{f}" (ping -n 2 127.0.0.1 >nul & del /f /q "{f}" >nul 2>&1)) & rmdir "{d}" >nul 2>&1"#
    );
    let cmd = std::env::var_os("ComSpec").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"));
    std::process::Command::new(cmd)
        .raw_arg("/d /c ")
        .raw_arg(&script)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
}

// ===================================================================== running service

/// PID of the service running on `data_dir` (the process holding its pipe).
pub fn running_service(data_dir: &Path) -> Option<u32> {
    use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING};
    use windows::Win32::System::Pipes::{GetNamedPipeServerProcessId, WaitNamedPipeW};
    let name = HSTRING::from(crate::ipc::pipe_name(data_dir));
    for _ in 0..10 {
        let h = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        };
        match h {
            Ok(h) => {
                let mut pid = 0u32;
                let ok = unsafe { GetNamedPipeServerProcessId(h, &mut pid) }.is_ok();
                unsafe {
                    let _ = CloseHandle(h);
                }
                return ok.then_some(pid).filter(|p| *p != 0);
            }
            Err(e) => {
                const ERROR_PIPE_BUSY: i32 = 231;
                if e.code().0 & 0xffff != ERROR_PIPE_BUSY {
                    return None;
                }
                unsafe {
                    let _ = WaitNamedPipeW(PCWSTR(name.as_ptr()), 500);
                }
            }
        }
    }
    None
}

/// End the service running on `data_dir`: ask it to quit (it ends its UI
/// process too), and if it is still there after `wait`, terminate it.
/// Returns its PID, or `None` if none was running.
pub fn stop_service(data_dir: &Path, wait: std::time::Duration) -> Option<u32> {
    // a test build never stops the Huck on the real data folder
    if cfg!(feature = "testhooks") && crate::store::custom_data_dir().is_none() {
        return None;
    }
    let pid = running_service(data_dir)?;
    crate::sys::signal_quit(data_dir);
    if !crate::sys::wait_process_exit(pid, wait) {
        // an older version without the quit signal, or one that hangs
        crate::sys::terminate(pid);
        crate::sys::wait_process_exit(pid, std::time::Duration::from_secs(3));
    }
    Some(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_paths() {
        let t = Targets::real(Path::new(r"C:\Users\x\AppData\Local\Programs"), Path::new(r"C:\Users\x\AppData\Roaming\Microsoft\Windows\Start Menu\Programs"));
        assert_eq!(t.exe(), PathBuf::from(r"C:\Users\x\AppData\Local\Programs\Huck\huck.exe"));
        assert_eq!(t.lnk, PathBuf::from(r"C:\Users\x\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Huck.lnk"));
        assert_eq!(t.uninstall_key, r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Huck");
        assert_eq!(t.run_key, r"Software\Microsoft\Windows\CurrentVersion\Run");
        assert!(!t.test);
    }

    #[test]
    fn choice_of_paths() {
        let temp = Path::new(r"C:\Users\x\AppData\Local\Temp");
        let real = || Some(Targets::real(Path::new(r"C:\P"), Path::new(r"C:\S")));
        // release build: always the real places, a test root is ignored
        let r = Targets::choose(false, Some(PathBuf::from(r"C:\Users\x\AppData\Local\Temp\t1")), temp, real).unwrap();
        assert!(!r.test);
        assert_eq!(r.program_dir, PathBuf::from(r"C:\P\Huck"));
        // testhooks build: never the real places
        assert_eq!(Targets::choose(true, None, temp, real), None);
        assert_eq!(Targets::choose(true, Some(PathBuf::from(r"D:\elsewhere")), temp, real), None);
        assert_eq!(Targets::choose(true, Some(PathBuf::from("relative")), temp, real), None);
        assert_eq!(Targets::choose(true, Some(temp.to_path_buf()), temp, real), None);
        let t = Targets::choose(true, Some(PathBuf::from(r"C:\Users\x\AppData\Local\Temp\t1")), temp, real).unwrap();
        assert!(t.test);
        assert!(is_below(&t.program_dir, temp) && is_below(&t.lnk, temp));
        assert!(t.uninstall_key.starts_with(r"Software\HuckTest\") && t.run_key.starts_with(r"Software\HuckTest\"));
        assert!(!t.uninstall_key.contains("CurrentVersion"));
    }

    /// This build's own choice: without testhooks the real places even when
    /// the test variable is set; with testhooks never the real places.
    #[test]
    fn current_build_choice() {
        let t = Targets::current();
        if cfg!(feature = "testhooks") {
            if let Some(t) = t {
                assert!(t.test);
                assert!(is_below(&t.program_dir, &std::env::temp_dir()));
            }
        } else {
            let t = t.expect("real targets");
            assert!(!t.test);
            assert!(norm(&t.exe()).ends_with(r"\programs\huck\huck.exe"));
            assert!(norm(&t.lnk).ends_with(r"\start menu\programs\huck.lnk"));
            assert_eq!(t.uninstall_key, r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Huck");
        }
    }

    #[test]
    fn setup_only_from_outside() {
        let t = Targets::test(&std::env::temp_dir().join("huck-setup-wanted"));
        let dl = Path::new(r"C:\Users\x\Downloads\Huck-Setup.exe");
        assert!(setup_wanted(dl, &t, true, true));
        assert!(!setup_wanted(dl, &t, true, false));
        assert!(!setup_wanted(dl, &t, false, true));
        assert!(!setup_wanted(&t.exe(), &t, true, true));
        let upper = PathBuf::from(t.exe().to_string_lossy().to_uppercase());
        assert!(!setup_wanted(&upper, &t, true, true));
    }

    #[test]
    fn below() {
        assert!(is_below(Path::new(r"C:\a\b"), Path::new(r"C:\a")));
        assert!(is_below(Path::new(r"c:\A\b\c"), Path::new(r"C:\a\")));
        assert!(!is_below(Path::new(r"C:\ab"), Path::new(r"C:\a")));
        assert!(!is_below(Path::new(r"C:\a"), Path::new(r"C:\a")));
    }
}
