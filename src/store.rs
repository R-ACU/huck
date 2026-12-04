//! Data folder and atomic JSON persistence.

use serde::{de::DeserializeOwned, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

/// `%APPDATA%\<DATA_DIR_NAME>`, overridable with `HUCK_DATA_DIR` (two instances on one machine).
pub fn data_dir() -> PathBuf {
    if let Some(d) = custom_data_dir() {
        return d;
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(crate::brand::DATA_DIR_NAME)
}

pub fn custom_data_dir() -> Option<PathBuf> {
    std::env::var_os("HUCK_DATA_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Default download folder: `Downloads\Huck`.
pub fn default_download_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join(crate::brand::DATA_DIR_NAME)
}

/// What a first start takes over from the data folder of the former working
/// name (`%APPDATA%\Toss`): identity and VirusTotal key (both DPAPI), friends
/// and requests, settings, history, the VirusTotal day counter.
pub const MIGRATE_FILES: &[&str] = &["identity.key", "vt.key", "state.json", "settings.json", "history.json", "vt-usage.json"];

/// Data folder of the former working name, if a first start should look there.
/// Test instances (`HUCK_DATA_DIR`) never touch the real one; with `testhooks`
/// `HUCK_TEST_LEGACY_DIR` names a throwaway source instead.
pub fn legacy_data_dir() -> Option<PathBuf> {
    #[cfg(feature = "testhooks")]
    if let Some(d) = std::env::var_os("HUCK_TEST_LEGACY_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(d));
    }
    if custom_data_dir().is_some() {
        return None;
    }
    dirs::config_dir().map(|d| d.join(crate::brand::LEGACY_NAME))
}

/// First start after the rename: `to` does not exist yet, `from` holds data of
/// the old name. Copies [`MIGRATE_FILES`] (never moves: the old folder stays as
/// it is) into a temporary sibling folder and renames that to `to` only when
/// every file arrived, so a failed or concurrent start never leaves half a
/// folder. `Ok(true)` if data was taken over.
pub fn migrate_legacy(from: &Path, to: &Path) -> std::io::Result<bool> {
    if to.exists() || !from.is_dir() {
        return Ok(false);
    }
    let present: Vec<&str> = MIGRATE_FILES.iter().copied().filter(|f| from.join(f).is_file()).collect();
    if present.is_empty() {
        return Ok(false);
    }
    let name = to.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "data".into());
    let tmp = to.with_file_name(format!("{name}.migrating-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let copied = (|| {
        std::fs::create_dir_all(&tmp)?;
        for f in &present {
            std::fs::copy(from.join(f), tmp.join(f))?;
        }
        Ok::<(), std::io::Error>(())
    })();
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, to) {
        let _ = std::fs::remove_dir_all(&tmp);
        // another start was faster: its folder wins
        return if to.exists() { Ok(false) } else { Err(e) };
    }
    Ok(true)
}

/// Write to `<file>.tmp`, flush to disk, then rename over the target.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

pub fn save_json<T: Serialize>(path: &Path, v: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(v).map_err(std::io::Error::other)?;
    write_atomic(path, &bytes)
}

pub fn load_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).unwrap_or_default(),
        Err(_) => T::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("huck-migrate-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn migrates_by_copy_and_keeps_dpapi_keys() {
        let base = tmp("copy");
        let from = base.join("Toss");
        let to = base.join("Huck");
        std::fs::create_dir_all(from.join("quarantine")).unwrap();
        // identity as an old build wrote it (DPAPI, same purpose)
        let id = crate::engine::load_identity(&from.join("identity.key")).unwrap();
        crate::secret::write(&from.join("vt.key"), b"vt-test-key", "toss-virustotal-key-v1").unwrap();
        for (f, body) in [("state.json", "{\"token\":\"t\"}"), ("settings.json", "{\"display_name\":\"Remo\"}"), ("history.json", "[]"), ("vt-usage.json", "{}")] {
            std::fs::write(from.join(f), body).unwrap();
        }
        std::fs::write(from.join("quarantine").join("x.bin"), b"x").unwrap();
        let before: Vec<_> = MIGRATE_FILES.iter().map(|f| std::fs::read(from.join(f)).unwrap()).collect();

        assert!(migrate_legacy(&from, &to).unwrap());
        for (i, f) in MIGRATE_FILES.iter().enumerate() {
            assert_eq!(std::fs::read(to.join(f)).unwrap(), before[i], "{f} copied byte for byte");
            assert_eq!(std::fs::read(from.join(f)).unwrap(), before[i], "{f} still in the old folder");
        }
        assert!(!to.join("quarantine").exists(), "only the listed files");
        // the copied DPAPI files still open
        assert_eq!(crate::engine::load_identity(&to.join("identity.key")).unwrap().public(), id.public());
        match crate::secret::read(&to.join("vt.key"), "toss-virustotal-key-v1").unwrap() {
            crate::secret::Stored::Protected(v) => assert_eq!(v, b"vt-test-key"),
            _ => panic!("vt.key not readable"),
        }
        // second start: the new folder exists, nothing happens
        std::fs::write(to.join("settings.json"), "{\"display_name\":\"Neu\"}").unwrap();
        assert!(!migrate_legacy(&from, &to).unwrap());
        assert_eq!(std::fs::read_to_string(to.join("settings.json")).unwrap(), "{\"display_name\":\"Neu\"}");
        assert!(std::fs::read_dir(&base).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains("migrating")));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn nothing_to_migrate() {
        let base = tmp("none");
        let from = base.join("Toss");
        let to = base.join("Huck");
        assert!(!migrate_legacy(&from, &to).unwrap(), "no old folder");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("unrelated.txt"), "x").unwrap();
        assert!(!migrate_legacy(&from, &to).unwrap(), "old folder without data");
        assert!(!to.exists());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
