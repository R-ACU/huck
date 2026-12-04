//! Installer and uninstaller against throwaway targets only: programs folder
//! and Start menu folder below %TEMP%, registry below HKCU\Software\HuckTest.
//! Nothing here touches the real Run, Uninstall or Start menu places.

use huck::install::{self, Targets};
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Sandbox {
    root: PathBuf,
    t: Targets,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("huck-install-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let t = Targets::test(&root);
        assert!(t.test);
        assert!(install::is_below(&t.program_dir, &std::env::temp_dir()));
        assert!(t.uninstall_key.starts_with(install::TEST_KEY_BASE));
        assert!(t.run_key.starts_with(install::TEST_KEY_BASE));
        Self { root, t }
    }

    /// A fake "downloaded" exe (any bytes do for copying and the shortcut).
    fn download(&self, bytes: &[u8]) -> PathBuf {
        let d = self.root.join("Downloads");
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("Huck-Setup.exe");
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn test_key(&self) -> String {
        // Software\HuckTest\<hash>
        let mut parts: Vec<&str> = self.t.run_key.split('\\').collect();
        parts.pop();
        parts.join("\\")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = install::reg_delete_tree(&self.test_key());
        install::reg_delete_if_empty(install::TEST_KEY_BASE);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn wait_until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < limit {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    f()
}

#[test]
fn install_writes_everything_and_uninstall_removes_it() {
    let sb = Sandbox::new("full");
    let t = &sb.t;
    let src = sb.download(b"MZ fake exe v1");
    let exe = install::install(&src, t, "1.2.3").unwrap();
    assert_eq!(exe, t.exe());
    assert_eq!(std::fs::read(&exe).unwrap(), b"MZ fake exe v1");

    // shortcut: name, target, icon, AppUserModelID
    assert_eq!(t.lnk.file_name().unwrap(), "Huck.lnk");
    let s = install::read_shortcut(&t.lnk).unwrap();
    assert!(install::same_path(&s.target, &exe), "target {:?}", s.target);
    assert!(install::same_path(&s.icon, &exe), "icon {:?}", s.icon);
    assert_eq!(s.icon_index, 0);
    assert_eq!(s.args, "");
    assert!(install::same_path(&s.workdir, &t.program_dir));
    assert_eq!(s.description, huck::brand::APP_NAME);
    assert_eq!(s.aumid.as_deref(), Some(huck::brand::AUMID));

    // uninstall entry ("Apps" in the Windows settings)
    let k = &t.uninstall_key;
    let get = |n: &str| install::reg_get_sz(k, n).unwrap_or_default();
    assert_eq!(get("DisplayName"), "Huck");
    assert_eq!(get("DisplayVersion"), "1.2.3");
    assert_eq!(get("Publisher"), "R-ACU");
    assert_eq!(get("DisplayIcon"), format!("{},0", exe.display()));
    assert_eq!(get("InstallLocation"), t.program_dir.display().to_string());
    assert_eq!(get("UninstallString"), format!("\"{}\" --uninstall", exe.display()));
    assert_eq!(install::reg_get_dword(k, "EstimatedSize"), Some(1));
    assert_eq!(install::reg_get_dword(k, "NoModify"), Some(1));
    assert_eq!(install::reg_get_dword(k, "NoRepair"), Some(1));

    // autostart value points at the installed exe
    install::set_run(t, Some(&exe)).unwrap();
    assert_eq!(install::reg_get_sz(&t.run_key, install::RUN_VALUE), Some(format!("\"{}\" --minimized", exe.display())));

    // an update swapped the exe: the installed copy refreshes the version on start
    assert!(!install::refresh_entry(t, &src, "1.3.0"), "only the installed exe may refresh");
    assert!(install::refresh_entry(t, &exe, "1.3.0"));
    assert_eq!(get("DisplayVersion"), "1.3.0");
    assert!(!install::refresh_entry(t, &exe, "1.3.0"), "nothing to do twice");

    // install again over it (replace): new bytes, same places
    let src2 = sb.download(b"MZ fake exe v2, longer");
    install::install(&src2, t, "1.4.0").unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"MZ fake exe v2, longer");
    assert_eq!(get("DisplayVersion"), "1.4.0");

    // updater leftovers go too
    std::fs::write(install::with_suffix(&exe, ".old"), b"old").unwrap();
    let r = install::remove(t, None);
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    assert_eq!(r.scheduled, None);
    assert!(r.dir_removed);
    assert!(!t.lnk.exists());
    assert!(!t.program_dir.exists());
    assert!(!install::reg_key_exists(&t.uninstall_key));
    assert_eq!(install::reg_get_sz(&t.run_key, install::RUN_VALUE), None);
    // the downloaded copy is not ours to delete
    assert!(src2.exists());
}

#[test]
fn running_exe_deletes_itself_after_exit() {
    let sb = Sandbox::new("self");
    let t = &sb.t;
    let src = sb.download(b"MZ running");
    let exe = install::install(&src, t, "1.0.0").unwrap();
    // pretend this exe is the running uninstaller: it is deleted by the cmd loop
    let r = install::remove(t, Some(&exe));
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    assert_eq!(r.scheduled.as_deref(), Some(exe.as_path()));
    assert!(!t.lnk.exists());
    assert!(!install::reg_key_exists(&t.uninstall_key));
    assert!(wait_until(Duration::from_secs(30), || !exe.exists() && !t.program_dir.exists()), "exe or folder still there");
}

#[test]
fn foreign_files_keep_the_folder() {
    let sb = Sandbox::new("foreign");
    let t = &sb.t;
    let src = sb.download(b"MZ");
    let exe = install::install(&src, t, "1.0.0").unwrap();
    let mine = t.program_dir.join("notes.txt");
    std::fs::write(&mine, b"not Huck's").unwrap();
    let r = install::remove(t, None);
    assert!(!exe.exists());
    assert!(!r.dir_removed);
    assert!(mine.exists(), "only Huck's own files are removed");
}

#[test]
fn running_exe_is_moved_aside_on_replace() {
    // a real running image (ping.exe as the "old" Huck): Windows lets it be
    // renamed, not deleted or overwritten; the new exe must go in anyway
    let sb = Sandbox::new("locked");
    let t = &sb.t;
    let ping = std::fs::read(r"C:\Windows\System32\PING.EXE").unwrap();
    let src = sb.download(&ping);
    let exe = install::install(&src, t, "1.0.0").unwrap();
    let mut child = std::process::Command::new(&exe)
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(std::fs::remove_file(&exe).is_err(), "a running exe cannot be deleted");
    let src2 = sb.download(b"MZ two");
    install::install(&src2, t, "2.0.0").unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"MZ two");
    assert!(install::with_suffix(&exe, ".old").exists());
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(install::with_suffix(&exe, ".old"));
}
