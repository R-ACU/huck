//! Shared data model: what is persisted and what the UI reads.

use crate::scan::{DefenderVerdict, Fate, KeyState, ScanPhase, ScanResult, ScanWhen, VtVerdict};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactKind {
    /// Mutual friends: files go both ways without a code.
    Friend,
    /// We entered their code and sent a request; they have not accepted yet.
    Outgoing,
    /// They contacted us with our code (sent a file) but we have not saved them.
    New,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contact {
    /// NodeId (iroh public key) as string.
    pub id: String,
    pub name: String,
    pub kind: ContactKind,
    pub added: DateTime<Local>,
    /// For `Outgoing`: the token from their code, sent along with offers.
    #[serde(default)]
    pub token: Option<String>,
    /// We accepted them but could not tell them yet (they were offline).
    #[serde(default)]
    pub notify_pending: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub name: String,
    pub at: DateTime<Local>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Blocked {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub display_name: String,
    pub allow_requests: bool,
    #[serde(default)]
    pub download_dir: Option<PathBuf>,
    pub autostart: bool,
    /// Virus scan: whose files are checked.
    #[serde(default)]
    pub scan_when: ScanWhen,
    /// Run Windows Defender on received files.
    #[serde(default = "yes")]
    pub defender: bool,
    /// Upload unknown programs to VirusTotal (off: uploaded files are visible to paying companies).
    #[serde(default)]
    pub vt_upload: bool,
    /// The stored VirusTotal key worked the last time it was used.
    /// The key itself is in `vt.key` (DPAPI), never here.
    #[serde(default)]
    pub vt_key_ok: bool,
    /// Look for a new version at start and every 6 hours.
    #[serde(default = "yes")]
    pub auto_update: bool,
    /// App language; English unless the user picks German.
    #[serde(default)]
    pub language: crate::i18n::Lang,
    /// The first-start screen (name) was confirmed. Missing in older files:
    /// shown once, with the name already filled in.
    #[serde(default)]
    pub onboarded: bool,
}

fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        let name = std::env::var("USERNAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Huck".into());
        Self {
            display_name: name,
            allow_requests: true,
            download_dir: None,
            autostart: true,
            scan_when: ScanWhen::OnlyNew,
            defender: true,
            vt_upload: false,
            vt_key_ok: false,
            auto_update: true,
            language: crate::i18n::Lang::En,
            onboarded: false,
        }
    }
}

/// Persisted in `state.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Persisted {
    /// Current invitation token (hex). Renewing replaces it.
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub contacts: Vec<Contact>,
    #[serde(default)]
    pub requests: Vec<Request>,
    #[serde(default)]
    pub blocked: Vec<Blocked>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dir {
    In,
    Out,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    /// Sender is hashing the files.
    Preparing,
    /// Offer is out, waiting for the receiver's decision.
    Waiting,
    Declined,
    Running,
    /// Receiver: checking SHA-256 and running the scan hook.
    Verifying,
    Done,
    /// At least one file was flagged by the scanner and stays in quarantine.
    Quarantined,
    Canceled { by_me: bool },
    Failed { reason: String },
    /// App was closed while the transfer was in flight.
    Interrupted,
}

impl Status {
    pub fn is_active(&self) -> bool {
        matches!(self, Status::Preparing | Status::Waiting | Status::Running | Status::Verifying)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileItem {
    pub name: String,
    pub size: u64,
    #[serde(default)]
    pub sha256: String,
    /// Outgoing: source path. Incoming: final path (Downloads or quarantine).
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Final verdict of the virus scan (incoming only).
    #[serde(default)]
    pub scan: Option<ScanResult>,
    /// VirusTotal: hash lookup before accepting, or our upload's analysis.
    #[serde(default)]
    pub vt: Option<VtVerdict>,
    #[serde(default)]
    pub defender: Option<DefenderVerdict>,
    /// Released or deleted from quarantine by the user.
    #[serde(default)]
    pub fate: Option<Fate>,
    /// File inside a sent folder: relative path starting with the folder name
    /// ("Fotos/2024/a.jpg", `/` separated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel: Option<String>,
}

impl FileItem {
    /// Name of the sent folder this file belongs to.
    pub fn root(&self) -> Option<&str> {
        self.rel.as_deref().and_then(|r| r.split('/').next())
    }
}

/// A sent folder: shown and handled as one item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub name: String,
    /// Every folder inside, root included (relative, `/`), empty ones too.
    #[serde(default)]
    pub dirs: Vec<String>,
    /// Outgoing: the source folder. Incoming: where it ended up (download
    /// folder, or quarantine when it is kept).
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Incoming: a file inside was flagged, the whole folder stays in quarantine.
    #[serde(default)]
    pub kept: bool,
}

/// One thing the user sent: a single file or a whole folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    File(usize),
    Folder(usize),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    /// Bytes per second (smoothed).
    pub speed: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transfer {
    pub id: u64,
    pub peer: String,
    pub dir: Dir,
    pub files: Vec<FileItem>,
    pub at: DateTime<Local>,
    pub status: Status,
    #[serde(skip)]
    pub progress: Option<Progress>,
    /// Incoming: the policy wants this transfer scanned.
    #[serde(default)]
    pub scan_on: bool,
    /// Incoming: what the scan after the download is doing.
    #[serde(skip)]
    pub phase: Option<ScanPhase>,
    /// Sent folders (their files are in `files` with `rel` set).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<Folder>,
}

impl Transfer {
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// What was sent, folders first, then single files.
    pub fn units(&self) -> Vec<Unit> {
        let mut v: Vec<Unit> = (0..self.folders.len()).map(Unit::Folder).collect();
        v.extend(self.files.iter().enumerate().filter(|(_, f)| f.rel.is_none()).map(|(i, _)| Unit::File(i)));
        v
    }

    /// Files of folder `k`.
    pub fn folder_files(&self, k: usize) -> impl Iterator<Item = (usize, &FileItem)> {
        let name = self.folders.get(k).map(|f| f.name.clone()).unwrap_or_default();
        self.files.iter().enumerate().filter(move |(_, f)| f.root() == Some(name.as_str()))
    }

    /// Name, file count and size of a unit.
    pub fn unit_info(&self, u: Unit) -> (String, usize, u64) {
        match u {
            Unit::File(i) => self.files.get(i).map(|f| (f.name.clone(), 1, f.size)).unwrap_or_default(),
            Unit::Folder(k) => {
                let (n, size) = self.folder_files(k).fold((0, 0), |(n, s), (_, f)| (n + 1, s + f.size));
                (self.folders.get(k).map(|f| f.name.clone()).unwrap_or_default(), n, size)
            }
        }
    }

    /// The transfer is exactly one folder.
    pub fn single_folder(&self) -> bool {
        self.folders.len() == 1 && self.files.iter().all(|f| f.rel.is_some())
    }

    /// Where "Show in folder" points: the first folder or file that left
    /// quarantine (released or clean).
    pub fn shown_path(&self) -> Option<PathBuf> {
        use crate::scan::Fate;
        for u in self.units() {
            match u {
                Unit::Folder(k) => {
                    let f = &self.folders[k];
                    if !f.kept || self.folder_files(k).any(|(_, x)| x.fate == Some(Fate::Released)) {
                        if let Some(p) = &f.path {
                            return Some(p.clone());
                        }
                    }
                }
                Unit::File(i) => {
                    let f = &self.files[i];
                    if f.path.is_some() && (f.fate == Some(Fate::Released) || !f.scan.as_ref().is_some_and(|s| s.is_threat())) {
                        return f.path.clone();
                    }
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Presence {
    pub online: bool,
    /// Selected path goes through a relay (None = unknown).
    pub relay: Option<bool>,
    /// Only meaningful inside the service process (not sent to the UI).
    #[serde(skip)]
    pub checked: Option<std::time::Instant>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NetState {
    #[default]
    Starting,
    Online,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AddStatus {
    Sending,
    /// Request delivered; waiting for them. Carries their name.
    Sent(String),
    /// Already friends (or they had added us too): now friends.
    Friends(String),
    Invalid,
    OwnCode,
    Failed,
}

/// Things the UI should pop a notification for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Notice {
    Offer(u64),
    Request(String),
}

/// Everything the UI reads. Cloned as a snapshot per frame; the service sends
/// it to the UI process (`ipc::Snapshot`, with the live transfer fields).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Model {
    pub my_id: String,
    pub token: String,
    pub settings: Settings,
    pub contacts: Vec<Contact>,
    pub requests: Vec<Request>,
    pub blocked: Vec<Blocked>,
    pub history: Vec<Transfer>,
    pub presence: HashMap<String, Presence>,
    pub net: NetState,
    pub add_status: Option<AddStatus>,
    /// Effective download folder (settings or override).
    pub download_dir: PathBuf,
    pub vt_key: KeyState,
    /// `MpCmdRun.exe` was found on this machine.
    pub defender_found: bool,
}

impl Model {
    pub fn contact(&self, id: &str) -> Option<&Contact> {
        self.contacts.iter().find(|c| c.id == id)
    }

    pub fn is_friend(&self, id: &str) -> bool {
        self.contact(id).is_some_and(|c| c.kind == ContactKind::Friend)
    }

    pub fn is_blocked(&self, id: &str) -> bool {
        self.blocked.iter().any(|b| b.id == id)
    }

    pub fn transfer(&self, id: u64) -> Option<&Transfer> {
        self.history.iter().find(|t| t.id == id)
    }

    pub fn transfer_mut(&mut self, id: u64) -> Option<&mut Transfer> {
        self.history.iter_mut().find(|t| t.id == id)
    }

    pub fn online(&self, id: &str) -> bool {
        self.presence.get(id).is_some_and(|p| p.online)
    }

    /// They sent a friend request that is still open.
    pub fn has_request(&self, id: &str) -> bool {
        self.requests.iter().any(|r| r.id == id)
    }

    /// Requests for the sidebar's request card: only people who are not in the
    /// contact list yet. Someone who sent a request and a file is a "new, not
    /// saved" contact and shows up there once, with the request on that row.
    pub fn open_requests(&self) -> Vec<&Request> {
        self.requests.iter().filter(|r| self.contact(&r.id).is_none()).collect()
    }

    /// Name for a NodeId: contact, request, or a short id.
    pub fn name_of(&self, id: &str) -> String {
        if let Some(c) = self.contact(id) {
            return c.name.clone();
        }
        if let Some(r) = self.requests.iter().find(|r| r.id == id) {
            return r.name.clone();
        }
        id.chars().take(8).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contact(id: &str, kind: ContactKind) -> Contact {
        Contact {
            id: id.into(),
            name: id.into(),
            kind,
            added: Local::now(),
            token: None,
            notify_pending: false,
        }
    }

    fn request(id: &str) -> Request {
        Request {
            id: id.into(),
            name: id.into(),
            at: Local::now(),
        }
    }

    /// Every way a person can be both a request and a contact: the sidebar lists
    /// them once (regression: a stranger stood under "Request" and "New, not saved").
    #[test]
    fn nobody_twice_in_the_sidebar() {
        let m = Model {
            contacts: vec![
            contact("new-with-request", ContactKind::New),
            contact("new", ContactKind::New),
            contact("outgoing-with-request", ContactKind::Outgoing),
                contact("friend-with-request", ContactKind::Friend),
            ],
            requests: vec![
                request("new-with-request"),
                request("outgoing-with-request"),
                request("friend-with-request"),
                request("only-request"),
            ],
            ..Model::default()
        };
        let open: Vec<&str> = m.open_requests().iter().map(|r| r.id.as_str()).collect();
        assert_eq!(open, vec!["only-request"]);
        for c in &m.contacts {
            assert!(!open.contains(&c.id.as_str()), "{} listed twice", c.id);
        }
        assert!(m.has_request("new-with-request"));
        assert!(!m.has_request("new"));
    }
}
