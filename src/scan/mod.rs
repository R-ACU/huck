//! Virus scan for received files (phase 2).
//!
//! 1. Before accepting: the sender announced a SHA-256 per file; if the policy
//!    says "scan" and a VirusTotal key is stored, [`vt`] looks the hashes up
//!    (nothing is uploaded). Results land in `FileItem.vt` while the offer waits.
//! 2. After the download, still in quarantine (SHA-256 already re-checked):
//!    Windows Defender ([`defender`]) scans each file; unknown programs are
//!    uploaded to VirusTotal only if the user switched that on. The final
//!    verdict per file goes to `FileItem.scan`; threats stay in quarantine.
//!
//! The flow itself lives in `transfer.rs`; this module holds the types, the
//! policy and the [`Service`] with the VirusTotal client.

pub mod defender;
pub mod vt;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Final verdict per received file (stored in the history).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScanResult {
    /// Not scanned because the policy trusts the sender (friend, or "never").
    Skipped,
    /// The user chose to skip the check ("accept without check" or "skip").
    UserSkipped,
    /// Scanning was wanted but nothing could check the file
    /// (Defender off or unavailable, VirusTotal did not know it).
    Unchecked,
    /// A scanner looked at the file and found nothing.
    Clean { by: String },
    /// A scanner flagged the file; it stays in quarantine.
    Threat { by: String, name: String },
}

impl ScanResult {
    pub fn is_threat(&self) -> bool {
        matches!(self, ScanResult::Threat { .. })
    }
}

/// VirusTotal's answer for one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VtVerdict {
    /// Lookup queued or running.
    Pending,
    Clean {
        total: u32,
        /// Year VirusTotal first saw the file.
        #[serde(default)]
        since: Option<i32>,
        /// Result of our own upload (not of a hash lookup).
        #[serde(default)]
        uploaded: bool,
    },
    Threat { positives: u32, total: u32, name: String },
    /// HTTP 404: VirusTotal has never seen this file.
    Unknown,
    /// HTTP 429: quota of the free key used up for now.
    Busy,
    /// Our own daily budget (500) is used up.
    DailyLimit,
    NoKey,
    BadKey,
    /// Network error.
    Offline,
    /// Not looked up (too many files in one offer, too big, skipped).
    NotChecked,
}

impl VtVerdict {
    pub fn is_threat(&self) -> bool {
        matches!(self, VtVerdict::Threat { .. })
    }
    pub fn is_clean(&self) -> bool {
        matches!(self, VtVerdict::Clean { .. })
    }
}

/// Windows Defender's answer for one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DefenderVerdict {
    Clean,
    Threat { name: String },
    /// The file vanished before or during the scan (real-time protection).
    Removed,
    /// Real-time protection blocks every access to the file (error 225).
    Blocked,
    /// MpCmdRun missing, Defender switched off or replaced by another antivirus.
    Unavailable { why: String },
    /// Switched off in the settings.
    Off,
}

/// What happened to a file kept in quarantine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fate {
    /// "Release anyway": moved to the download folder.
    Released,
    Deleted,
    /// Gone before the user decided (real-time protection removed it).
    Gone,
    /// "Release anyway" failed: real-time protection blocks the file.
    Blocked,
}

/// Settings choice "when to scan".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanWhen {
    /// Only files from people who are not saved friends.
    #[default]
    OnlyNew,
    Always,
    Never,
}

impl ScanWhen {
    pub fn wants(self, from_friend: bool) -> bool {
        match self {
            ScanWhen::OnlyNew => !from_friend,
            ScanWhen::Always => true,
            ScanWhen::Never => false,
        }
    }
}

/// What the scan of a downloaded transfer is doing right now (not persisted,
/// but sent to the UI process).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    /// Waiting for VirusTotal lookups that are still running.
    Lookup,
    Defender,
    Upload,
    Analysis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanPhase {
    pub step: Step,
    /// File index (0-based) and number of files.
    pub index: usize,
    pub count: usize,
}

/// State of the stored VirusTotal key, shown in the settings.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum KeyState {
    #[default]
    Missing,
    /// Stored, not checked in this session.
    Saved,
    Checking,
    Ok,
    Bad,
    Busy,
    Offline(String),
    /// Could not be stored (DPAPI or disk).
    StoreFailed,
}

/// Extensions treated as programs (stricter rules for people you do not know).
pub const PROGRAM_EXT: [&str; 13] = [
    "exe", "msi", "bat", "cmd", "scr", "ps1", "vbs", "js", "jar", "com", "dll", "lnk", "hta",
];

pub fn is_program(name: &str) -> bool {
    std::path::Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .is_some_and(|e| PROGRAM_EXT.contains(&e.as_str()))
}

/// Lookups per offer: the free key allows 4 per minute, so a big folder would
/// block the queue for a long time. Programs first, then the biggest files.
pub const LOOKUPS_PER_OFFER: usize = 4;

/// Indices of the files to look up (unique hashes only).
pub fn pick_lookups(files: &[(String, u64, String)]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..files.len()).collect();
    idx.sort_by_key(|&i| (!is_program(&files[i].0), std::cmp::Reverse(files[i].1)));
    let mut seen = std::collections::HashSet::new();
    idx.into_iter()
        .filter(|&i| seen.insert(files[i].2.clone()))
        .take(LOOKUPS_PER_OFFER)
        .collect()
}

/// Final verdict from what VirusTotal and Defender said.
pub fn final_verdict(vt: Option<&VtVerdict>, def: Option<&DefenderVerdict>) -> ScanResult {
    match (vt, def) {
        (_, Some(DefenderVerdict::Threat { name })) => ScanResult::Threat {
            by: "defender".into(),
            name: name.clone(),
        },
        (_, Some(DefenderVerdict::Removed | DefenderVerdict::Blocked)) => ScanResult::Threat {
            by: "defender".into(),
            name: String::new(),
        },
        (Some(VtVerdict::Threat { name, .. }), _) => ScanResult::Threat {
            by: "virustotal".into(),
            name: name.clone(),
        },
        (_, Some(DefenderVerdict::Clean)) => ScanResult::Clean { by: "defender".into() },
        (Some(VtVerdict::Clean { .. }), _) => ScanResult::Clean { by: "virustotal".into() },
        _ => ScanResult::Unchecked,
    }
}

/// Scanner state shared by all transfers of one engine.
pub struct Service {
    pub vt: vt::Client,
    /// `MpCmdRun.exe`, looked up once.
    defender: std::sync::OnceLock<Option<PathBuf>>,
}

impl Service {
    pub fn new(vt: vt::Client) -> Self {
        Self {
            vt,
            defender: std::sync::OnceLock::new(),
        }
    }

    pub fn defender_exe(&self) -> Option<PathBuf> {
        self.defender.get_or_init(defender::find).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs() {
        assert!(is_program("FPS_Boost_Setup.EXE"));
        assert!(is_program("x.ps1") && is_program("a.lnk") && is_program("b.hta"));
        assert!(!is_program("clip.mp4") && !is_program("exe"));
    }

    #[test]
    fn policy() {
        assert!(ScanWhen::OnlyNew.wants(false) && !ScanWhen::OnlyNew.wants(true));
        assert!(ScanWhen::Always.wants(true) && !ScanWhen::Never.wants(false));
    }

    #[test]
    fn lookup_order() {
        let f = |n: &str, s: u64, h: &str| (n.to_string(), s, h.to_string());
        let files = vec![
            f("a.mp4", 900, "h1"),
            f("b.exe", 10, "h2"),
            f("c.zip", 500, "h3"),
            f("d.mp4", 900, "h1"),
            f("e.txt", 1, "h5"),
            f("f.txt", 2, "h6"),
        ];
        assert_eq!(pick_lookups(&files), vec![1, 0, 2, 5]);
    }

    #[test]
    fn verdicts() {
        let vt_bad = VtVerdict::Threat { positives: 3, total: 70, name: "X".into() };
        assert!(final_verdict(Some(&vt_bad), Some(&DefenderVerdict::Clean)).is_threat());
        assert!(final_verdict(None, Some(&DefenderVerdict::Removed)).is_threat());
        assert_eq!(
            final_verdict(Some(&VtVerdict::Unknown), Some(&DefenderVerdict::Off)),
            ScanResult::Unchecked
        );
        let clean = VtVerdict::Clean { total: 70, since: None, uploaded: false };
        assert_eq!(
            final_verdict(Some(&clean), Some(&DefenderVerdict::Unavailable { why: "x".into() })),
            ScanResult::Clean { by: "virustotal".into() }
        );
    }
}
