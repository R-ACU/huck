//! File transfers: offer, decision, streaming, quarantine, SHA-256 check,
//! scan hook, move into the download folder.

use crate::engine::{Decision, Engine};
use crate::i18n::t;
use crate::model::*;
use crate::proto::{read_frame, write_frame, OfferFile, Req, Resp, CODE_CANCEL, MAX_FILES};
use crate::relpath;
use crate::scan::{self, defender, DefenderVerdict, KeyState, ScanPhase, ScanResult, Step, VtVerdict};
use anyhow::{anyhow, Result};
use chrono::Local;
use iroh::endpoint::{Connection, ReadError, RecvStream, SendStream, VarInt, WriteError};
use iroh::EndpointId;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const CHUNK: usize = 1 << 20;
const DECISION_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const PUBLISH_EVERY: Duration = Duration::from_millis(150);

fn new_id() -> u64 {
    // stay within JSON-safe integers
    rand::random::<u64>() >> 12
}

/// Throughput meter with a smoothed speed.
struct Meter {
    bytes: u64,
    last: Instant,
    last_bytes: u64,
    speed: f64,
}

impl Meter {
    fn new() -> Self {
        Self {
            bytes: 0,
            last: Instant::now(),
            last_bytes: 0,
            speed: 0.0,
        }
    }

    /// Returns true when it is time to publish progress.
    fn add(&mut self, n: u64) -> bool {
        self.bytes += n;
        let dt = self.last.elapsed();
        if dt < PUBLISH_EVERY {
            return false;
        }
        let inst = (self.bytes - self.last_bytes) as f64 / dt.as_secs_f64();
        self.speed = if self.speed == 0.0 { inst } else { 0.75 * self.speed + 0.25 * inst };
        self.last = Instant::now();
        self.last_bytes = self.bytes;
        true
    }
}

fn set_status(eng: &Engine, tid: u64, st: Status) {
    eng.update(|m| {
        if let Some(t) = m.transfer_mut(tid) {
            if !st.is_active() {
                t.progress = None;
            }
            t.status = st;
        }
    });
    eng.save_history();
}

fn publish(eng: &Engine, tid: u64, done: u64, total: u64, speed: f64) {
    eng.update(|m| {
        if let Some(t) = m.transfer_mut(tid) {
            t.progress = Some(Progress { done, total, speed });
        }
    });
}

/// Windows-safe file name from whatever the sender announced.
pub fn sanitize_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.chars().count() > 180 {
        let ext = Path::new(&s)
            .extension()
            .map(|e| e.to_string_lossy().chars().take(16).collect::<String>())
            .unwrap_or_default();
        let stem: String = s.chars().take(160).collect();
        s = if ext.is_empty() { stem } else { format!("{stem}.{ext}") };
    }
    let stem = Path::new(&s)
        .file_stem()
        .map(|x| x.to_string_lossy().to_uppercase())
        .unwrap_or_default();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.as_str()) {
        s = format!("_{s}");
    }
    if s.is_empty() || s == "." || s == ".." {
        s = "file".into();
    }
    s
}

/// Move `src` into `dir` as `name`, adding " (1)", " (2)" … on collisions.
pub fn move_unique(src: &Path, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let p = Path::new(name);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = p.extension().map(|s| s.to_string_lossy().to_string());
    for i in 0..10_000u32 {
        let candidate = if i == 0 {
            name.to_string()
        } else {
            match &ext {
                Some(e) => format!("{stem} ({i}).{e}"),
                None => format!("{stem} ({i})"),
            }
        };
        let dst = dir.join(&candidate);
        if dst.exists() {
            continue;
        }
        match crate::sys::move_no_replace(src, &dst) {
            Ok(()) => return Ok(dst),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free file name"))
}

/// "Operation did not complete successfully because the file contains a virus".
pub fn is_virus_error(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(225) | Some(226))
}

/// Rename a folder, retried for a few seconds.
async fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(p) = to.parent() {
        tokio::fs::create_dir_all(p).await?;
    }
    let mut last = None;
    for _ in 0..12 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("rename failed")))
}

/// [`move_unique`], retried for a few seconds: right after a scan, Windows
/// Defender's real-time protection may still hold or be removing the file.
async fn move_retry(src: &Path, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    let mut last = None;
    for attempt in 0..12 {
        match move_unique(src, dir, name) {
            Ok(p) => return Ok(p),
            Err(e) if (e.kind() == std::io::ErrorKind::NotFound && !src.exists()) || is_virus_error(&e) => return Err(e),
            Err(e) => {
                if attempt == 0 {
                    eprintln!("[huck] move attempt failed ({e}), retrying");
                }
                last = Some(e);
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("move failed")))
}

fn hex(d: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(d)
}

fn is_sha_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

// ===================================================================== send

/// What the user dropped or picked, expanded: single files plus whole folders.
#[derive(Default)]
pub(crate) struct Collected {
    pub files: Vec<FileItem>,
    pub folders: Vec<Folder>,
}

fn file_item(name: String, size: u64, path: PathBuf, rel: Option<String>) -> FileItem {
    FileItem {
        name,
        size,
        sha256: String::new(),
        path: Some(path),
        scan: None,
        vt: None,
        defender: None,
        fate: None,
        rel,
    }
}

/// Walk a folder without following symbolic links or junctions (they are
/// skipped, never sent). Every relative path must pass `relpath::check`, so
/// the receiver can rebuild the tree exactly.
pub(crate) fn walk_folder(root: &Path, root_name: &str, out: &mut Collected) -> std::result::Result<(), String> {
    relpath::check_name(root_name).map_err(|e| format!("{root_name}: {e}"))?;
    let mut dirs = vec![root_name.to_string()];
    let mut stack = vec![(root.to_path_buf(), root_name.to_string())];
    while let Some((dir, rel)) = stack.pop() {
        let rd = std::fs::read_dir(&dir).map_err(|e| format!("{rel}: {e}"))?;
        let mut entries: Vec<std::fs::DirEntry> = rd.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        let mut subdirs = Vec::new();
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(meta) = std::fs::symlink_metadata(e.path()) else { continue };
            if meta.file_type().is_symlink() {
                continue; // links and junctions are not followed
            }
            let child = format!("{rel}/{name}");
            relpath::check(&child).map_err(|err| format!("{child}: {err}"))?;
            if meta.is_dir() {
                dirs.push(child.clone());
                subdirs.push((e.path(), child));
            } else if meta.is_file() {
                out.files.push(file_item(name, meta.len(), e.path(), Some(child)));
            }
            if out.files.len() + dirs.len() > MAX_FILES {
                return Err(t().too_many_files.to_string());
            }
        }
        // depth first, in name order
        stack.extend(subdirs.into_iter().rev());
    }
    out.folders.push(Folder {
        name: root_name.to_string(),
        dirs,
        path: Some(root.to_path_buf()),
        kept: false,
    });
    Ok(())
}

/// Expand the dropped paths. Unreadable paths and links are skipped; a folder
/// that cannot be sent as it is (bad name, too long, too many files) fails the
/// whole send with a reason the user sees in the history.
pub(crate) fn collect(eng: &Engine, paths: &[PathBuf]) -> std::result::Result<Collected, String> {
    let mut out = Collected::default();
    for p in paths {
        if let Some(b) = eng.test_blob(p) {
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
            out.files.push(file_item(name, b.len() as u64, p.clone(), None));
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(p) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = p.file_name().map(|n| n.to_string_lossy().to_string());
        if meta.is_file() {
            out.files.push(file_item(name.unwrap_or_else(|| "file".into()), meta.len(), p.clone(), None));
        } else if meta.is_dir() {
            // a drive root has no name
            let base = name.unwrap_or_else(|| "Folder".into());
            // two dropped folders with the same name stay apart
            let mut root = base.clone();
            let mut n = 2;
            while out.folders.iter().any(|f| relpath::key(&f.name) == relpath::key(&root)) {
                root = format!("{base} ({n})");
                n += 1;
            }
            walk_folder(p, &root, &mut out)?;
        }
    }
    if out.files.len() > MAX_FILES {
        return Err(t().too_many_files.to_string());
    }
    // testhooks: a file inside a folder may be sent from memory (EICAR test)
    for f in out.files.iter_mut() {
        if let Some(b) = f.path.as_deref().and_then(|p| eng.test_blob(p)) {
            f.size = b.len() as u64;
        }
    }
    Ok(out)
}

pub(crate) async fn send(eng: Engine, pid: String, paths: Vec<PathBuf>) {
    let e2 = eng.clone();
    let collected = tokio::task::spawn_blocking(move || collect(&e2, &paths))
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    let tid = new_id();
    let (c, failed) = match collected {
        Ok(c) => (c, None),
        Err(reason) => (Collected::default(), Some(reason)),
    };
    if c.files.is_empty() && c.folders.is_empty() && failed.is_none() {
        return;
    }
    let total: u64 = c.files.iter().map(|f| f.size).sum();
    eng.update(|m| {
        m.history.push(Transfer {
            id: tid,
            peer: pid.clone(),
            dir: Dir::Out,
            files: c.files,
            at: Local::now(),
            status: Status::Preparing,
            progress: Some(Progress {
                done: 0,
                total,
                speed: 0.0,
            }),
            scan_on: false,
            phase: None,
            folders: c.folders,
        })
    });
    if let Some(reason) = failed {
        set_status(&eng, tid, Status::Failed { reason });
        return;
    }
    eng.save_history();
    let cancel = CancellationToken::new();
    eng.0.cancels.lock().insert(tid, cancel.clone());
    let st = match send_inner(&eng, tid, &pid, &cancel).await {
        Ok(st) => st,
        Err(e) => {
            let reason = if cancel.is_cancelled() {
                None
            } else {
                Some(e)
            };
            match reason {
                None => Status::Canceled { by_me: true },
                Some(e) => Status::Failed {
                    reason: e.to_string(),
                },
            }
        }
    };
    eng.0.cancels.lock().remove(&tid);
    set_status(&eng, tid, st);
}

/// Hash a file on a blocking thread, publishing preparation progress.
async fn hash_file(eng: &Engine, tid: u64, path: PathBuf, base: u64, total: u64, cancel: &CancellationToken) -> Result<String> {
    if let Some(b) = eng.test_blob(&path) {
        return Ok(hex(&Sha256::digest(&b)));
    }
    let eng2 = eng.clone();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || -> Result<String> {
        use std::io::Read;
        let mut f = std::fs::File::open(&path)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; CHUNK];
        let mut meter = Meter::new();
        let mut done = 0u64;
        loop {
            if cancel.is_cancelled() {
                return Err(anyhow!("canceled"));
            }
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            done += n as u64;
            if meter.add(n as u64) {
                publish(&eng2, tid, base + done, total, 0.0);
            }
        }
        Ok(hex(&h.finalize()))
    })
    .await?
}

async fn send_inner(eng: &Engine, tid: u64, pid: &str, cancel: &CancellationToken) -> Result<Status> {
    let (files, folders) = eng
        .with(|m| m.transfer(tid).map(|t| (t.files.clone(), t.folders.clone())))
        .unwrap_or_default();
    let total: u64 = files.iter().map(|f| f.size).sum();

    // 1. fingerprints
    let mut base = 0;
    let mut hashes = Vec::new();
    for f in &files {
        let p = f.path.clone().ok_or_else(|| anyhow!("no path"))?;
        hashes.push(hash_file(eng, tid, p, base, total, cancel).await?);
        base += f.size;
    }
    eng.update(|m| {
        if let Some(t) = m.transfer_mut(tid) {
            for (f, h) in t.files.iter_mut().zip(&hashes) {
                f.sha256 = h.clone();
            }
            t.status = Status::Waiting;
            t.progress = None;
        }
    });
    eng.save_history();

    // 2. offer
    let peer = EndpointId::from_str(pid).map_err(|e| anyhow!("{e}"))?;
    let token = eng.with(|m| {
        m.contact(pid)
            .filter(|c| c.kind != ContactKind::Friend)
            .and_then(|c| c.token.clone())
    });
    let offer = Req::Offer {
        name: eng.my_name(),
        token,
        files: files
            .iter()
            .zip(&hashes)
            .map(|(f, h)| OfferFile {
                name: f.name.clone(),
                size: f.size,
                sha256: h.clone(),
                path: f.rel.clone(),
            })
            .collect(),
        dirs: folders.iter().flat_map(|f| f.dirs.iter().cloned()).collect(),
    };
    let (_conn, mut s, mut r, _) = tokio::select! {
        r = eng.open_stream(peer) => r.map_err(|_| anyhow!(t().unreachable))?,
        _ = cancel.cancelled() => return Ok(Status::Canceled { by_me: true }),
    };
    write_frame(&mut s, &offer).await.map_err(|_| anyhow!(t().unreachable))?;
    let resp: Resp = tokio::select! {
        r = read_frame(&mut r) => r.map_err(|_| anyhow!(t().unreachable))?,
        _ = cancel.cancelled() => {
            let _ = s.reset(VarInt::from_u32(CODE_CANCEL));
            return Ok(Status::Canceled { by_me: true });
        }
    };
    match resp {
        Resp::Accept => {}
        Resp::Decline => return Ok(Status::Declined),
        _ => return Err(anyhow!("protocol")),
    }
    eng.note_conn_path(pid, peer);

    // 3. data
    set_status(eng, tid, Status::Running);
    publish(eng, tid, 0, total, 0.0);
    let mut buf = vec![0u8; CHUNK];
    let mut meter = Meter::new();
    let mut sent = 0u64;
    for f in &files {
        let p = f.path.clone().ok_or_else(|| anyhow!("no path"))?;
        let blob = eng.test_blob(&p);
        let mut file: Box<dyn AsyncRead + Unpin + Send> = match blob {
            Some(b) => Box::new(std::io::Cursor::new(b)),
            None => Box::new(tokio::fs::File::open(&p).await?),
        };
        let mut left = f.size;
        while left > 0 {
            let want = (left as usize).min(CHUNK);
            let n = tokio::select! {
                r = file.read(&mut buf[..want]) => r?,
                _ = cancel.cancelled() => {
                    let _ = s.reset(VarInt::from_u32(CODE_CANCEL));
                    return Ok(Status::Canceled { by_me: true });
                }
            };
            if n == 0 {
                let _ = s.reset(VarInt::from_u32(CODE_CANCEL));
                return Err(anyhow!("file changed while sending"));
            }
            tokio::select! {
                w = s.write_all(&buf[..n]) => match w {
                    Ok(()) => {}
                    Err(WriteError::Stopped(_)) => return Ok(Status::Canceled { by_me: false }),
                    Err(_) => return Err(anyhow!(t().conn_lost)),
                },
                _ = cancel.cancelled() => {
                    let _ = s.reset(VarInt::from_u32(CODE_CANCEL));
                    return Ok(Status::Canceled { by_me: true });
                }
            }
            left -= n as u64;
            sent += n as u64;
            if meter.add(n as u64) {
                publish(eng, tid, sent, total, meter.speed);
            }
        }
    }
    publish(eng, tid, total, total, meter.speed);
    let _ = s.finish();

    // 4. receiver's verdict
    let done: Resp = tokio::select! {
        r = read_frame(&mut r) => r.map_err(|_| anyhow!(t().conn_lost))?,
        _ = cancel.cancelled() => return Ok(Status::Canceled { by_me: true }),
    };
    match done {
        Resp::Done { ok: true, .. } => Ok(Status::Done),
        Resp::Done { ok: false, reason } => Ok(Status::Failed {
            reason: reason.unwrap_or_else(|| t().failed.to_string()),
        }),
        _ => Err(anyhow!("protocol")),
    }
}

// ===================================================================== receive

fn set_phase(eng: &Engine, tid: u64, phase: Option<ScanPhase>) {
    eng.update(|m| {
        if let Some(t) = m.transfer_mut(tid) {
            t.phase = phase;
        }
    });
}

/// Update one or more files of a transfer.
fn with_files(eng: &Engine, tid: u64, f: impl FnOnce(&mut [FileItem])) {
    eng.update(|m| {
        if let Some(t) = m.transfer_mut(tid) {
            f(&mut t.files);
        }
    });
}

/// Before the decision: look the announced hashes up at VirusTotal, one after
/// the other through the shared rate limiter. Files with the same hash share
/// the answer. Quota, key or network trouble stops the remaining lookups.
async fn vt_lookups(eng: Engine, tid: u64, hashes: Vec<String>, cancel: CancellationToken) {
    for (i, h) in hashes.iter().enumerate() {
        let v = eng.0.scan.vt.lookup(h, &cancel).await;
        if cancel.is_cancelled() {
            return;
        }
        match &v {
            VtVerdict::Clean { .. } | VtVerdict::Threat { .. } | VtVerdict::Unknown => eng.note_key_state(KeyState::Ok),
            VtVerdict::BadKey => eng.note_key_state(KeyState::Bad),
            _ => {}
        }
        let stop = !matches!(v, VtVerdict::Clean { .. } | VtVerdict::Threat { .. } | VtVerdict::Unknown);
        let rest: Vec<String> = if stop { hashes[i..].to_vec() } else { vec![h.clone()] };
        with_files(&eng, tid, |files| {
            for f in files.iter_mut() {
                if rest.contains(&f.sha256) && f.vt == Some(VtVerdict::Pending) {
                    f.vt = Some(v.clone());
                }
            }
        });
        eng.save_history();
        if stop {
            return;
        }
    }
}

/// How the files of an accepted offer are checked after the download.
#[derive(Clone, Copy)]
struct Plan {
    /// The policy wants a scan.
    on: bool,
    /// "Accept without check".
    user_skipped: bool,
}

/// Turn an announced offer into history items, or `None` when anything is
/// off: no files, too many, bad fingerprints, or a folder path that could
/// escape the quarantine or collide (see `relpath::check`). Every file inside
/// a folder needs its parent folder announced; no two entries may land on the
/// same name (Windows compares case-insensitively).
pub(crate) fn plan_offer(files: &[OfferFile], dirs: &[String]) -> Option<(Vec<FileItem>, Vec<Folder>)> {
    use std::collections::HashSet;
    if (files.is_empty() && dirs.is_empty()) || files.len() + dirs.len() > MAX_FILES {
        return None;
    }
    if !files.iter().all(|f| is_sha_hex(&f.sha256)) {
        return None;
    }
    files.iter().try_fold(0u64, |a, f| a.checked_add(f.size))?;
    // folders: roots first in the order they appear, every parent announced
    let mut keys: HashSet<String> = HashSet::new();
    let mut folders: Vec<Folder> = Vec::new();
    for d in dirs {
        let parts = relpath::check(d).ok()?;
        if !keys.insert(relpath::key(d)) {
            return None;
        }
        if parts.len() == 1 {
            folders.push(Folder {
                name: d.clone(),
                dirs: vec![d.clone()],
                path: None,
                kept: false,
            });
        } else {
            let parent = parts[..parts.len() - 1].join("/");
            if !keys.contains(&relpath::key(&parent)) {
                return None;
            }
            let root = folders.iter_mut().find(|f| f.name == parts[0])?;
            root.dirs.push(d.clone());
        }
    }
    let mut items = Vec::with_capacity(files.len());
    for f in files {
        let (name, rel) = match &f.path {
            Some(p) => {
                let parts = relpath::check(p).ok()?;
                if parts.len() < 2 {
                    return None;
                }
                let parent = parts[..parts.len() - 1].join("/");
                if !keys.contains(&relpath::key(&parent)) || !keys.insert(relpath::key(p)) {
                    return None;
                }
                (parts[parts.len() - 1].to_string(), Some(p.clone()))
            }
            None => (sanitize_name(&f.name), None),
        };
        items.push(FileItem {
            name,
            size: f.size,
            sha256: f.sha256.to_lowercase(),
            path: None,
            scan: None,
            vt: None,
            defender: None,
            fate: None,
            rel,
        });
    }
    Some((items, folders))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn receive(
    eng: Engine,
    conn: Connection,
    mut s: SendStream,
    mut r: RecvStream,
    pid: String,
    name: String,
    token: Option<String>,
    files: Vec<OfferFile>,
    dirs: Vec<String>,
) {
    // validate the announcement
    let Some((mut items, folders)) = plan_offer(&files, &dirs) else {
        Engine::reject(&conn);
        return;
    };
    // authorize: friends always, others only with a valid token from our current code
    let is_friend = eng.with(|m| m.is_friend(&pid));
    if !is_friend {
        let ok = token.as_deref().is_some_and(|tk| eng.token_valid(tk));
        if !ok {
            Engine::reject(&conn);
            return;
        }
        let kind = eng.with(|m| m.contact(&pid).map(|c| c.kind));
        if kind.is_none() {
            eng.upsert_contact(&pid, &name, ContactKind::New, None);
            eng.save_state();
        }
    }
    eng.cache_conn(conn.remote_id(), &conn);
    eng.set_presence(&pid, true, None);
    eng.note_conn_path(&pid, conn.remote_id());

    let tid = new_id();
    let scan_on = eng.with(|m| m.settings.scan_when.wants(is_friend));
    let has_key = eng.0.scan.vt.has_key();
    // VirusTotal lookups before the decision (nothing is uploaded here);
    // at most four per offer, programs first, also for files inside folders
    let mut hashes = Vec::new();
    if scan_on {
        let meta: Vec<(String, u64, String)> = items.iter().map(|f| (f.name.clone(), f.size, f.sha256.clone())).collect();
        if has_key {
            hashes = scan::pick_lookups(&meta).into_iter().map(|i| meta[i].2.clone()).collect();
        }
        for f in items.iter_mut() {
            f.vt = Some(if !has_key {
                VtVerdict::NoKey
            } else if hashes.contains(&f.sha256) {
                VtVerdict::Pending
            } else {
                VtVerdict::NotChecked
            });
        }
    }
    let total: u64 = items.iter().map(|f| f.size).sum();
    eng.update(|m| {
        m.history.push(Transfer {
            id: tid,
            peer: pid.clone(),
            dir: Dir::In,
            files: items.clone(),
            at: Local::now(),
            status: Status::Waiting,
            progress: None,
            scan_on,
            phase: None,
            folders: folders.clone(),
        })
    });
    eng.save_history();

    let (tx, rx) = oneshot::channel::<Decision>();
    let cancel = CancellationToken::new();
    // skipping the check also fires when the whole transfer is canceled
    let skip = cancel.child_token();
    eng.0.cancels.lock().insert(tid, cancel.clone());
    eng.0.skips.lock().insert(tid, skip.clone());
    let lookup_cancel = cancel.child_token();
    let mut lookups = (!hashes.is_empty()).then(|| {
        let (e, c) = (eng.clone(), lookup_cancel.clone());
        eng.0.rt.spawn(vt_lookups(e, tid, hashes, c))
    });
    if eng.auto_accept() {
        let _ = tx.send(Decision::Accept);
    } else {
        eng.0.decisions.lock().insert(tid, tx);
    }
    eng.notice(Notice::Offer(tid));

    let mut probe = [0u8; 1];
    let decision = tokio::select! {
        d = rx => Some(d.unwrap_or(Decision::Decline)),
        _ = r.read(&mut probe) => None, // sender canceled (or misbehaved)
        _ = tokio::time::sleep(DECISION_TIMEOUT) => Some(Decision::Decline),
        _ = cancel.cancelled() => Some(Decision::Decline),
        _ = eng.0.shutdown.cancelled() => Some(Decision::Decline),
    };
    eng.0.decisions.lock().remove(&tid);
    if !matches!(decision, Some(Decision::Accept)) {
        // declined or unchecked: spare the VirusTotal quota
        lookup_cancel.cancel();
        mark_pending(&eng, tid, VtVerdict::NotChecked);
    }

    let st = match decision {
        None => Status::Canceled { by_me: false },
        Some(Decision::Decline) => {
            let _ = write_frame(&mut s, &Resp::Decline).await;
            let _ = s.finish();
            Status::Declined
        }
        Some(d) => {
            let plan = Plan {
                on: scan_on,
                user_skipped: d == Decision::AcceptUnchecked,
            };
            let ctx = Rx {
                tid,
                plan,
                cancel: &cancel,
                skip: &skip,
            };
            match receive_data(&eng, &ctx, &items, &folders, total, &mut s, &mut r, lookups.as_mut()).await {
                Ok(st) => st,
                Err(e) => {
                    let reason = e.to_string();
                    let _ = write_frame(
                        &mut s,
                        &Resp::Done {
                            ok: false,
                            reason: Some(reason.clone()),
                        },
                    )
                    .await;
                    let _ = s.finish();
                    Status::Failed { reason }
                }
            }
        }
    };
    lookup_cancel.cancel();
    mark_pending(&eng, tid, VtVerdict::NotChecked);
    let _ = std::fs::remove_dir_all(quarantine_dir(&eng, tid));
    eng.0.cancels.lock().remove(&tid);
    eng.0.skips.lock().remove(&tid);
    set_phase(&eng, tid, None);
    set_status(&eng, tid, st);
}

/// Lookups that never finished get a final answer.
fn mark_pending(eng: &Engine, tid: u64, v: VtVerdict) {
    with_files(eng, tid, |files| {
        for f in files.iter_mut() {
            if f.vt == Some(VtVerdict::Pending) {
                f.vt = Some(v.clone());
            }
        }
    });
}

fn quarantine_dir(eng: &Engine, tid: u64) -> PathBuf {
    eng.data_dir().join("quarantine").join(tid.to_string())
}

/// Per-transfer context for the receive path.
struct Rx<'a> {
    tid: u64,
    plan: Plan,
    cancel: &'a CancellationToken,
    skip: &'a CancellationToken,
}

/// Where things live in the quarantine of one transfer: a single file in its
/// own folder `<i>\<name>` (a flagged file cannot be renamed, its folder can),
/// a sent folder as `d<k>\<root>\...` (the tree as sent).
struct QLayout {
    files: Vec<PathBuf>,
    /// `d<k>` per folder (renamed as a whole when the folder is kept).
    holders: Vec<PathBuf>,
    /// `d<k>\<root>` per folder.
    roots: Vec<PathBuf>,
}

fn layout(qdir: &Path, items: &[FileItem], folders: &[Folder]) -> QLayout {
    let holders: Vec<PathBuf> = (0..folders.len()).map(|k| qdir.join(format!("d{k}"))).collect();
    let roots: Vec<PathBuf> = folders.iter().zip(&holders).map(|(f, h)| h.join(&f.name)).collect();
    let files = items
        .iter()
        .enumerate()
        .map(|(i, f)| match (f.root(), &f.rel) {
            (Some(root), Some(rel)) => {
                let k = folders.iter().position(|x| x.name == root).unwrap_or(0);
                relpath::join(&holders[k], rel)
            }
            _ => qdir.join(i.to_string()).join(&f.name),
        })
        .collect();
    QLayout { files, holders, roots }
}

/// Move a whole folder into `dir` as `name`, adding " (1)", " (2)" … when the
/// name is taken. Renames on the same drive; between drives it copies and then
/// removes the source.
pub fn move_dir_unique(src: &Path, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    const ERROR_NOT_SAME_DEVICE: i32 = 17;
    std::fs::create_dir_all(dir)?;
    for i in 0..10_000u32 {
        let candidate = if i == 0 { name.to_string() } else { format!("{name} ({i})") };
        let dst = dir.join(&candidate);
        if dst.exists() {
            continue;
        }
        match crate::sys::rename_no_replace(src, &dst) {
            Ok(()) => return Ok(dst),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) if e.raw_os_error() == Some(ERROR_NOT_SAME_DEVICE) => {
                match std::fs::create_dir(&dst) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                }
                copy_tree(src, &dst)?;
                std::fs::remove_dir_all(src)?;
                return Ok(dst);
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free folder name"))
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let to = dst.join(e.file_name());
        let ft = e.file_type()?;
        if ft.is_dir() {
            std::fs::create_dir(&to)?;
            copy_tree(&e.path(), &to)?;
        } else if ft.is_file() {
            std::fs::copy(e.path(), &to)?;
        }
    }
    Ok(())
}

/// [`move_dir_unique`], retried for a few seconds (Defender may still hold a file).
async fn move_dir_retry(src: &Path, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    let mut last = None;
    for _ in 0..12 {
        match move_dir_unique(src, dir, name) {
            Ok(p) => return Ok(p),
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("move failed")))
}

#[allow(clippy::too_many_arguments)]
async fn receive_data(
    eng: &Engine,
    rx: &Rx<'_>,
    items: &[FileItem],
    folders: &[Folder],
    total: u64,
    s: &mut SendStream,
    r: &mut RecvStream,
    lookups: Option<&mut tokio::task::JoinHandle<()>>,
) -> Result<Status> {
    let (tid, cancel) = (rx.tid, rx.cancel);
    write_frame(s, &Resp::Accept).await?;
    set_status(eng, tid, Status::Running);
    publish(eng, tid, 0, total, 0.0);

    let qdir = quarantine_dir(eng, tid);
    let ql = layout(&qdir, items, folders);
    tokio::fs::create_dir_all(&qdir).await.map_err(|_| anyhow!(t().disk_error))?;
    // the folder trees, empty sub folders included
    for (f, h) in folders.iter().zip(&ql.holders) {
        for d in &f.dirs {
            tokio::fs::create_dir_all(relpath::join(h, d)).await.map_err(|_| anyhow!(t().disk_error))?;
        }
    }
    let mut buf = vec![0u8; CHUNK];
    let mut meter = Meter::new();
    let mut got = 0u64;

    // 1. stream into quarantine, hashing on the fly
    for (f, qpath) in items.iter().zip(&ql.files) {
        if let Some(dir) = qpath.parent() {
            tokio::fs::create_dir_all(dir).await.map_err(|_| anyhow!(t().disk_error))?;
        }
        let mut out = tokio::fs::File::create(qpath)
            .await
            .map_err(|_| anyhow!(t().disk_error))?;
        let mut h = Sha256::new();
        let mut left = f.size;
        while left > 0 {
            let want = (left as usize).min(CHUNK);
            let n = tokio::select! {
                rd = r.read(&mut buf[..want]) => match rd {
                    Ok(Some(n)) => n,
                    Ok(None) => return Err(anyhow!(t().conn_lost)),
                    Err(ReadError::Reset(_)) => return Ok(Status::Canceled { by_me: false }),
                    Err(_) => return Err(anyhow!(t().conn_lost)),
                },
                _ = cancel.cancelled() => {
                    let _ = r.stop(VarInt::from_u32(CODE_CANCEL));
                    return Ok(Status::Canceled { by_me: true });
                }
            };
            out.write_all(&buf[..n]).await.map_err(|_| {
                let _ = r.stop(VarInt::from_u32(CODE_CANCEL));
                anyhow!(t().disk_error)
            })?;
            h.update(&buf[..n]);
            left -= n as u64;
            got += n as u64;
            if meter.add(n as u64) {
                publish(eng, tid, got, total, meter.speed);
            }
        }
        out.flush().await.map_err(|_| anyhow!(t().disk_error))?;
        drop(out);
        // 2. our own fingerprint must match the announcement (sender could lie)
        if hex(&h.finalize()) != f.sha256 {
            return Err(anyhow!(t().checksum_bad));
        }
    }
    publish(eng, tid, total, total, meter.speed);
    set_status(eng, tid, Status::Verifying);

    // 3. virus scan. Everything stays in quarantine until here.
    let mut results = scan_files(eng, rx, items, folders, &ql, lookups).await;
    set_phase(eng, tid, None);
    if cancel.is_cancelled() {
        // canceled or app closing: nothing leaves quarantine unchecked
        return Ok(Status::Canceled { by_me: true });
    }

    // 4. clean things go to the download folder; flagged ones stay in quarantine
    let dl = eng.with(|m| m.download_dir.clone());
    let kept_root = eng.data_dir().join("quarantine-kept");
    let mut finals: Vec<Option<PathBuf>> = vec![None; items.len()];
    let mut out_folders = folders.to_vec();
    let mut any_threat = false;
    let flag = |res: &mut ScanResult, i: usize, v: DefenderVerdict| {
        *res = ScanResult::Threat {
            by: "defender".into(),
            name: String::new(),
        };
        with_files(eng, tid, |fs| fs[i].defender = Some(v));
    };
    // single files
    for (i, f) in items.iter().enumerate().filter(|(_, f)| f.rel.is_none()) {
        let q = &ql.files[i];
        let res = &mut results[i];
        if !q.exists() {
            // real-time protection removed it after the scan
            flag(res, i, DefenderVerdict::Removed);
            any_threat = true;
            continue;
        }
        if !res.is_threat() {
            match move_retry(q, &dl, &f.name).await {
                Ok(dest) => {
                    finals[i] = Some(dest);
                    continue;
                }
                Err(_) if !q.exists() => {
                    flag(res, i, DefenderVerdict::Removed);
                    any_threat = true;
                    continue;
                }
                // real-time protection blocks the file (e.g. after "skip"): keep it
                Err(e) if is_virus_error(&e) => flag(res, i, DefenderVerdict::Blocked),
                Err(_) => return Err(anyhow!(t().disk_error)),
            }
        }
        // keep in quarantine: rename the file's folder, never the file
        any_threat = true;
        let from = q.parent().map(Path::to_path_buf).unwrap_or_default();
        let to = kept_root.join(format!("{tid}-{i}"));
        match rename_retry(&from, &to).await {
            Ok(()) => finals[i] = Some(to.join(&f.name)),
            Err(_) if !q.exists() => flag(res, i, DefenderVerdict::Removed),
            Err(e) => {
                eprintln!("[huck] keep {} -> {}: {e}", from.display(), to.display());
                return Err(anyhow!(t().disk_error));
            }
        }
    }
    // folders: one flagged file keeps the whole folder in quarantine
    for (k, fo) in folders.iter().enumerate() {
        let members: Vec<usize> = items.iter().enumerate().filter(|(_, f)| f.root() == Some(fo.name.as_str())).map(|(i, _)| i).collect();
        for &i in &members {
            if !ql.files[i].exists() {
                flag(&mut results[i], i, DefenderVerdict::Removed);
            }
        }
        let threat = members.iter().any(|&i| results[i].is_threat());
        let rest = |base: &Path, rel: &str| relpath::join(base, rel.split_once('/').map(|x| x.1).unwrap_or(""));
        if !threat {
            match move_dir_retry(&ql.roots[k], &dl, &fo.name).await {
                Ok(dest) => {
                    for &i in &members {
                        finals[i] = items[i].rel.as_deref().map(|r| rest(&dest, r));
                    }
                    out_folders[k].path = Some(dest);
                    continue;
                }
                Err(e) => {
                    eprintln!("[huck] move folder {}: {e}", ql.roots[k].display());
                    if !is_virus_error(&e) {
                        return Err(anyhow!(t().disk_error));
                    }
                }
            }
        }
        any_threat = true;
        let to = kept_root.join(format!("{tid}-d{k}"));
        match rename_retry(&ql.holders[k], &to).await {
            Ok(()) => {
                let root = to.join(&fo.name);
                for &i in &members {
                    // the tree has moved: look at the new place
                    let np = items[i].rel.as_deref().map(|r| rest(&root, r));
                    if np.as_ref().is_some_and(|p| p.exists()) || results[i].is_threat() {
                        finals[i] = np;
                    }
                }
                out_folders[k].path = Some(root);
                out_folders[k].kept = true;
            }
            Err(e) => {
                eprintln!("[huck] keep {} -> {}: {e}", ql.holders[k].display(), to.display());
                return Err(anyhow!(t().disk_error));
            }
        }
    }
    eng.update(|m| {
        if let Some(tr) = m.transfer_mut(tid) {
            for ((fi, p), res) in tr.files.iter_mut().zip(finals).zip(results) {
                if p.is_none() {
                    fi.fate = Some(scan::Fate::Gone);
                }
                fi.path = p;
                fi.scan = Some(res);
            }
            tr.folders = out_folders;
        }
    });
    write_frame(s, &Resp::Done { ok: true, reason: None }).await.ok();
    let _ = s.finish();
    Ok(if any_threat { Status::Quarantined } else { Status::Done })
}

/// Defender (a single file, or a whole folder at once) and the optional
/// VirusTotal upload of unknown programs. Returns the final verdict per file;
/// files after a skip are `UserSkipped`.
async fn scan_files(
    eng: &Engine,
    rx: &Rx<'_>,
    items: &[FileItem],
    folders: &[Folder],
    ql: &QLayout,
    lookups: Option<&mut tokio::task::JoinHandle<()>>,
) -> Vec<ScanResult> {
    let (tid, skip) = (rx.tid, rx.skip);
    let n = items.len();
    if !rx.plan.on {
        return vec![ScanResult::Skipped; n];
    }
    if rx.plan.user_skipped {
        return vec![ScanResult::UserSkipped; n];
    }
    let settings = eng.with(|m| m.settings.clone());
    let svc = &eng.0.scan;
    // what Defender looks at: each sent folder once, each single file once
    let mut units: Vec<(PathBuf, Vec<usize>)> = folders
        .iter()
        .enumerate()
        .map(|(k, fo)| {
            let members = items.iter().enumerate().filter(|(_, f)| f.root() == Some(fo.name.as_str())).map(|(i, _)| i).collect();
            (ql.roots[k].clone(), members)
        })
        .collect();
    units.extend(items.iter().enumerate().filter(|(_, f)| f.rel.is_none()).map(|(i, _)| (ql.files[i].clone(), vec![i])));
    let count = units.len();

    // lookups from before the decision that are still running: wait a little
    if let Some(j) = lookups {
        if !j.is_finished() {
            set_phase(eng, tid, Some(ScanPhase { step: Step::Lookup, index: 0, count }));
            tokio::select! {
                _ = j => {}
                _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                _ = skip.cancelled() => {}
            }
        }
    }

    let exe = if settings.defender { svc.defender_exe() } else { None };
    let mut out: Vec<Option<ScanResult>> = vec![None; n];
    for (u, (target, members)) in units.iter().enumerate() {
        let phase = |step| Some(ScanPhase { step, index: u, count });
        if skip.is_cancelled() {
            for &i in members {
                out[i] = Some(ScanResult::UserSkipped);
            }
            continue;
        }
        let report = match (&exe, settings.defender) {
            (_, false) => Some((DefenderVerdict::Off, Vec::new())),
            (None, true) => Some((DefenderVerdict::Unavailable { why: "MpCmdRun.exe not found".into() }, Vec::new())),
            (Some(exe), true) => {
                set_phase(eng, tid, phase(Step::Defender));
                defender::scan_report(exe, target, skip).await
            }
        };
        let Some((def, flagged)) = report else {
            for &i in members {
                out[i] = Some(ScanResult::UserSkipped);
            }
            continue;
        };
        // a folder report names the flagged files; if it names none, all count
        let is_folder = items.get(members.first().copied().unwrap_or(0)).is_some_and(|f| f.rel.is_some()) || members.is_empty();
        let per_file = |i: usize| -> DefenderVerdict {
            if !is_folder || !matches!(def, DefenderVerdict::Threat { .. }) || flagged.is_empty() {
                return def.clone();
            }
            let q = &ql.files[i];
            if flagged.iter().any(|p| p.as_os_str().eq_ignore_ascii_case(q.as_os_str())) {
                def.clone()
            } else {
                DefenderVerdict::Clean
            }
        };
        for &i in members {
            let def_i = per_file(i);
            with_files(eng, tid, |fs| fs[i].defender = Some(def_i.clone()));
            let mut vt = eng.with(|m| m.transfer(tid).and_then(|t| t.files.get(i)).and_then(|f| f.vt.clone()));
            // unknown program and the user allowed uploads: let VirusTotal analyse it
            let f = &items[i];
            let flagged_i = matches!(def_i, DefenderVerdict::Threat { .. } | DefenderVerdict::Removed);
            if settings.vt_upload && !flagged_i && scan::is_program(&f.name) && vt == Some(VtVerdict::Unknown) && svc.vt.has_key() && !skip.is_cancelled() {
                set_phase(eng, tid, phase(Step::Upload));
                match svc.vt.upload(&ql.files[i], &f.name, skip).await {
                    Ok(id) => {
                        set_phase(eng, tid, phase(Step::Analysis));
                        let v = svc.vt.analysis(&id, skip).await;
                        if !skip.is_cancelled() && v != VtVerdict::NotChecked {
                            with_files(eng, tid, |fs| fs[i].vt = Some(v.clone()));
                            vt = Some(v);
                        }
                    }
                    Err(scan::vt::VtErr::Canceled) => {}
                    Err(e) => {
                        if e == scan::vt::VtErr::BadKey {
                            eng.note_key_state(KeyState::Bad);
                        }
                    }
                }
            }
            out[i] = Some(if skip.is_cancelled() {
                ScanResult::UserSkipped
            } else {
                scan::final_verdict(vt.as_ref(), Some(&def_i))
            });
        }
    }
    out.into_iter().map(|r| r.unwrap_or(ScanResult::UserSkipped)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(sanitize_name("..\\..\\evil.exe"), "evil.exe");
        assert_eq!(sanitize_name("a/b/c.txt"), "c.txt");
        assert_eq!(sanitize_name("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_name("what?.png"), "what_.png");
        assert_eq!(sanitize_name("trail. . "), "trail");
        assert_eq!(sanitize_name(""), "file");
        assert_eq!(sanitize_name(".."), "file");
    }

    fn of(path: Option<&str>, name: &str) -> OfferFile {
        OfferFile {
            name: name.into(),
            size: 1,
            sha256: "ab".repeat(32),
            path: path.map(String::from),
        }
    }

    fn dirs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn offer_plans() {
        // a folder with a nested and an empty sub folder plus a loose file
        let (items, folders) = plan_offer(
            &[of(Some("Fotos/a.jpg"), "a.jpg"), of(Some("Fotos/2024/b.jpg"), "b.jpg"), of(None, "x.txt")],
            &dirs(&["Fotos", "Fotos/2024", "Fotos/leer"]),
        )
        .unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].dirs, dirs(&["Fotos", "Fotos/2024", "Fotos/leer"]));
        assert_eq!(items[1].name, "b.jpg");
        assert_eq!(items[1].root(), Some("Fotos"));
        assert_eq!(items[2].rel, None);
        // only empty folders is a valid offer
        assert!(plan_offer(&[], &dirs(&["Leer"])).is_some());
        assert!(plan_offer(&[], &[]).is_none());
    }

    #[test]
    fn evil_offers_are_rejected() {
        let d = dirs(&["Fotos", "Fotos/sub"]);
        let bad: Vec<(Vec<OfferFile>, Vec<String>)> = vec![
            (vec![of(Some("../evil.exe"), "evil.exe")], d.clone()),
            (vec![of(Some("Fotos/../../evil.exe"), "evil.exe")], d.clone()),
            (vec![of(Some("C:/Windows/evil.exe"), "evil.exe")], d.clone()),
            (vec![of(Some("/abs/evil.exe"), "evil.exe")], d.clone()),
            (vec![of(Some("//server/share/evil.exe"), "evil.exe")], d.clone()),
            (vec![of(Some(r"Fotos\..\evil.exe"), "evil.exe")], d.clone()),
            (vec![of(Some("Fotos/a.txt:hidden"), "a.txt")], d.clone()),
            (vec![of(Some("Fotos/CON"), "CON")], d.clone()),
            (vec![of(Some("Fotos/nul.txt"), "nul.txt")], d.clone()),
            (vec![of(Some("Fotos/trail."), "trail.")], d.clone()),
            // file outside every announced folder, or in an unannounced sub folder
            (vec![of(Some("Other/a.txt"), "a.txt")], d.clone()),
            (vec![of(Some("Fotos/nope/a.txt"), "a.txt")], d.clone()),
            // a path that is only the folder name
            (vec![of(Some("Fotos"), "Fotos")], d.clone()),
            // same file twice (case-insensitive), file named like a folder
            (vec![of(Some("Fotos/a.txt"), "a.txt"), of(Some("Fotos/A.TXT"), "A.TXT")], d.clone()),
            (vec![of(Some("Fotos/sub"), "sub")], d.clone()),
            // folders: sub folder without its parent, duplicate, evil names
            (vec![], dirs(&["Fotos/sub"])),
            (vec![], dirs(&["Fotos", "fotos"])),
            (vec![], dirs(&["..", "Fotos"])),
            (vec![], dirs(&["Fotos", "Fotos/../x"])),
            (vec![], dirs(&["C:"])),
            // bad fingerprint
            (vec![OfferFile { sha256: "zz".into(), ..of(None, "x") }], vec![]),
        ];
        for (files, dirs) in bad {
            assert!(plan_offer(&files, &dirs).is_none(), "{files:?} {dirs:?}");
        }
        // sizes that overflow
        let big = OfferFile { size: u64::MAX, ..of(None, "a") };
        assert!(plan_offer(&[big.clone(), big], &[]).is_none());
    }

    #[test]
    fn walks_and_moves_folders() {
        let base = std::env::temp_dir().join(format!("huck-unit-walk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("src").join("Übung Ä");
        std::fs::create_dir_all(src.join("sub").join("tief")).unwrap();
        std::fs::create_dir_all(src.join("leer")).unwrap();
        std::fs::write(src.join("a.txt"), b"a").unwrap();
        std::fs::write(src.join("sub").join("tief").join("b.bin"), b"bb").unwrap();
        let mut c = Collected::default();
        walk_folder(&src, "Übung Ä", &mut c).unwrap();
        let rels: Vec<String> = c.files.iter().map(|f| f.rel.clone().unwrap()).collect();
        assert_eq!(rels, vec!["Übung Ä/a.txt", "Übung Ä/sub/tief/b.bin"]);
        assert_eq!(c.folders[0].dirs, dirs(&["Übung Ä", "Übung Ä/leer", "Übung Ä/sub", "Übung Ä/sub/tief"]));
        // the receiver accepts exactly what the sender walked
        let offer: Vec<OfferFile> = c.files.iter().map(|f| of(f.rel.as_deref(), &f.name)).collect();
        assert!(plan_offer(&offer, &c.folders[0].dirs).is_some());
        // moving twice: "Name", then "Name (1)"
        let dl = base.join("dl");
        for want in ["Übung Ä", "Übung Ä (1)"] {
            let tmp = base.join("q").join("Übung Ä");
            std::fs::create_dir_all(tmp.join("leer")).unwrap();
            let d = move_dir_unique(&tmp, &dl, "Übung Ä").unwrap();
            assert_eq!(d.file_name().unwrap().to_string_lossy(), want);
            assert!(d.join("leer").is_dir());
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn unique_names() {
        let base = std::env::temp_dir().join(format!("huck-unit-{}", std::process::id()));
        let src_dir = base.join("src");
        let dst_dir = base.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        for i in 0..3 {
            let p = src_dir.join(format!("f{i}"));
            std::fs::write(&p, b"x").unwrap();
            let d = move_unique(&p, &dst_dir, "clip.mp4").unwrap();
            let want = if i == 0 { "clip.mp4".to_string() } else { format!("clip ({i}).mp4") };
            assert_eq!(d.file_name().unwrap().to_string_lossy(), want);
        }
        std::fs::remove_dir_all(&base).unwrap();
    }
}
