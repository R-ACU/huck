//! End-to-end over the real iroh network (n0 relays + DNS), two to four engines
//! in one process, each with its own throwaway data and download folder under
//! %TEMP%. Needs internet, therefore ignored by default:
//!
//!     cargo test --test e2e -- --ignored --nocapture
//!
//! `scan_flow` also lets Windows Defender scan the EICAR test file inside the
//! throwaway folder (Defender shows its own notice) and uses a local
//! VirusTotal mock server, never the real service.

mod common;

use rand::RngCore;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use huck::model::{AddStatus, ContactKind, Dir, Model, Status};
use huck::{Engine, Options};

fn engine(base: &Path, name: &str) -> Engine {
    let mut o = Options::new(base.join(name).join("data"));
    o.download_override = Some(base.join(name).join("downloads"));
    let e = Engine::open(o, tokio::runtime::Handle::current()).expect("open engine");
    e.start();
    e
}

async fn wait(e: &Engine, secs: u64, what: &str, f: impl Fn(&Model) -> bool) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(secs) {
        if e.with(&f) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timeout waiting for: {what}");
}

/// Send a friend request, retrying while the target's address is not yet
/// published in DNS. Returns the final status.
async fn add(from: &Engine, code: &str, tries: u32) -> AddStatus {
    let mut last = AddStatus::Failed;
    for i in 0..tries {
        from.clear_add_status();
        from.add_friend(code);
        let start = Instant::now();
        loop {
            let st = from.with(|m| m.add_status.clone());
            match st {
                Some(AddStatus::Sending) | None if start.elapsed() < Duration::from_secs(60) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Some(s) => {
                    last = s;
                    break;
                }
                None => break,
            }
        }
        if !matches!(last, AddStatus::Failed) {
            return last;
        }
        if i + 1 < tries {
            eprintln!("  request attempt {} failed, retrying", i + 1);
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }
    last
}

fn sha_file(p: &Path) -> String {
    let mut h = Sha256::new();
    let mut f = std::fs::File::open(p).unwrap();
    std::io::copy(&mut f, &mut h).unwrap();
    data_encoding::HEXLOWER.encode(&h.finalize())
}

fn write_random(p: &Path, bytes: usize) {
    let mut f = std::io::BufWriter::new(std::fs::File::create(p).unwrap());
    let mut rng = rand::rng();
    let mut buf = vec![0u8; 1 << 20];
    let mut left = bytes;
    while left > 0 {
        let n = left.min(buf.len());
        rng.fill_bytes(&mut buf[..n]);
        f.write_all(&buf[..n]).unwrap();
        left -= n;
    }
    f.flush().unwrap();
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|r| r.filter_map(|e| e.ok()).map(|e| e.path()).collect())
        .unwrap_or_default()
}

fn last_in(e: &Engine, peer: &str) -> Option<huck::model::Transfer> {
    e.with(|m| {
        m.history
            .iter()
            .rev()
            .find(|t| t.peer == peer && t.dir == Dir::In)
            .cloned()
    })
}

fn last_out(e: &Engine, peer: &str) -> Option<huck::model::Transfer> {
    e.with(|m| {
        m.history
            .iter()
            .rev()
            .find(|t| t.peer == peer && t.dir == Dir::Out)
            .cloned()
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs internet (iroh n0 relays and DNS)"]
async fn end_to_end() {
    let base = std::env::temp_dir().join(format!("huck-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    let a = engine(&base, "a");
    let b = engine(&base, "b");
    let a_id = a.id().to_string();
    let b_id = b.id().to_string();
    assert!(a.wait_online(Duration::from_secs(40)).await, "a online");
    assert!(b.wait_online(Duration::from_secs(40)).await, "b online");
    eprintln!("[ok] both endpoints online");

    // --- code + friend request + accept
    let code_b = b.my_code();
    assert!(code_b.starts_with("huck1") && code_b.len() == 69);
    let st = add(&a, &code_b, 5).await;
    assert!(matches!(st, AddStatus::Sent(_)), "request sent: {st:?}");
    wait(&b, 20, "request at b", |m| m.requests.iter().any(|r| r.id == a_id)).await;
    assert!(a.with(|m| m.contact(&b_id).map(|c| c.kind)) == Some(ContactKind::Outgoing));
    b.accept_request(&a_id);
    wait(&a, 40, "a sees b as friend", |m| m.is_friend(&b_id)).await;
    wait(&b, 5, "b sees a as friend", |m| m.is_friend(&a_id)).await;
    eprintln!("[ok] request, accept, both friends");

    // --- 200 MB random file
    let src = base.join("src");
    std::fs::create_dir_all(&src).unwrap();
    let big = src.join("big file.bin");
    write_random(&big, 200 * 1024 * 1024);
    let want = sha_file(&big);
    let t0 = Instant::now();
    a.send_files(&b_id, vec![big.clone()]);
    wait(&b, 120, "offer at b", |m| {
        m.history.iter().any(|t| t.peer == a_id && t.dir == Dir::In && t.status == Status::Waiting)
    })
    .await;
    let tid = last_in(&b, &a_id).unwrap().id;
    b.decide(tid, true);
    wait(&b, 600, "b receives big file", |m| {
        m.transfer(tid).is_some_and(|t| !t.status.is_active())
    })
    .await;
    let tin = last_in(&b, &a_id).unwrap();
    assert_eq!(tin.status, Status::Done, "receiver status");
    wait(&a, 30, "a sees done", |m| {
        m.history.iter().any(|t| t.dir == Dir::Out && t.status == Status::Done)
    })
    .await;
    let secs = t0.elapsed().as_secs_f64();
    let got = tin.files[0].path.clone().expect("final path");
    assert!(got.starts_with(base.join("b").join("downloads")), "in download dir: {}", got.display());
    assert_eq!(got.file_name().unwrap().to_string_lossy(), "big file.bin");
    assert_eq!(sha_file(&got), want, "sha256 matches");
    assert_eq!(tin.files[0].scan, Some(huck::scan::ScanResult::Skipped));
    assert!(!base.join("b").join("data").join("quarantine").join(tid.to_string()).exists());
    let relay = b.with(|m| m.presence.get(&a_id).and_then(|p| p.relay));
    eprintln!(
        "[ok] 200 MB in {secs:.1} s ({:.1} MB/s), sha256 ok, relay path: {relay:?}",
        200.0 / secs
    );

    // --- same name again: collision resolved with " (1)"
    a.send_files(&b_id, vec![big.clone()]);
    wait(&b, 120, "second offer", |m| {
        m.history.iter().filter(|t| t.dir == Dir::In && t.status == Status::Waiting).count() == 1
    })
    .await;
    let tid2 = last_in(&b, &a_id).unwrap().id;
    b.decide(tid2, true);
    wait(&b, 600, "second receive", |m| m.transfer(tid2).is_some_and(|t| !t.status.is_active())).await;
    let p2 = b.with(|m| m.transfer(tid2).unwrap().files[0].path.clone()).unwrap();
    assert_eq!(p2.file_name().unwrap().to_string_lossy(), "big file (1).bin");
    eprintln!("[ok] name collision -> {}", p2.display());

    // --- decline
    let small = src.join("small.txt");
    std::fs::write(&small, b"hello").unwrap();
    let before = files_in(&base.join("b").join("downloads")).len();
    a.send_files(&b_id, vec![small.clone()]);
    wait(&b, 60, "small offer", |m| {
        m.history.iter().any(|t| t.dir == Dir::In && t.status == Status::Waiting)
    })
    .await;
    let tid3 = last_in(&b, &a_id).unwrap().id;
    b.decide(tid3, false);
    wait(&a, 30, "a sees declined", |m| {
        m.history.iter().rev().find(|t| t.dir == Dir::Out).is_some_and(|t| t.status == Status::Declined)
    })
    .await;
    assert_eq!(b.with(|m| m.transfer(tid3).unwrap().status.clone()), Status::Declined);
    assert_eq!(files_in(&base.join("b").join("downloads")).len(), before, "nothing written");
    eprintln!("[ok] decline");

    // --- renewing the code rejects the old token
    let c = engine(&base, "c");
    let c_id = c.id().to_string();
    assert!(c.wait_online(Duration::from_secs(40)).await);
    let old = b.my_code();
    b.renew_code();
    let new = b.my_code();
    assert_ne!(old, new);
    assert_eq!(&old[..5 + 51], &new[..5 + 51], "same NodeId part");
    let st = add(&c, &old, 1).await;
    assert_eq!(st, AddStatus::Failed, "old token rejected");
    assert!(!b.with(|m| m.requests.iter().any(|r| r.id == c_id)));
    assert!(b.with(|m| m.is_friend(&a_id)), "friends survive renewal");
    let st = add(&c, &new, 3).await;
    assert!(matches!(st, AddStatus::Sent(_)), "new code works: {st:?}");
    wait(&b, 20, "request from c", |m| m.requests.iter().any(|r| r.id == c_id)).await;
    eprintln!("[ok] old code rejected after renew, new code accepted");

    // --- blocked NodeId is rejected even with a valid code
    let d = engine(&base, "d");
    let d_id = d.id().to_string();
    assert!(d.wait_online(Duration::from_secs(40)).await);
    b.block(&d_id);
    let st = add(&d, &new, 1).await;
    assert_eq!(st, AddStatus::Failed, "blocked rejected");
    assert!(!b.with(|m| m.requests.iter().any(|r| r.id == d_id)));
    eprintln!("[ok] blocked NodeId rejected");

    // --- blocking a friend stops their offers
    b.block(&a_id);
    a.send_files(&b_id, vec![small.clone()]);
    wait(&a, 60, "a's offer fails", |m| {
        m.history.iter().rev().find(|t| t.dir == Dir::Out).is_some_and(|t| matches!(t.status, Status::Failed { .. }))
    })
    .await;
    assert!(last_in(&b, &a_id).unwrap().id == tid3, "no new incoming transfer");
    let _ = last_out(&a, &b_id);
    eprintln!("[ok] blocked friend rejected");

    for e in [&a, &b, &c, &d] {
        e.shutdown().await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _ = std::fs::remove_dir_all(&base);
}

fn in_by_name(e: &Engine, peer: &str, name: &str) -> Option<huck::model::Transfer> {
    e.with(|m| {
        m.history
            .iter()
            .rev()
            .find(|t| t.peer == peer && t.dir == Dir::In && t.files.first().is_some_and(|f| f.name == name))
            .cloned()
    })
}

async fn wait_offer(b: &Engine, a_id: &str, name: &str) -> u64 {
    wait(b, 120, &format!("offer {name}"), |m| {
        m.history.iter().any(|t| t.peer == a_id && t.status == Status::Waiting && t.files[0].name == name)
    })
    .await;
    in_by_name(b, a_id, name).unwrap().id
}

async fn wait_end(b: &Engine, tid: u64, what: &str) -> huck::model::Transfer {
    wait(b, 300, what, |m| m.transfer(tid).is_some_and(|t| !t.status.is_active())).await;
    b.with(|m| m.transfer(tid).cloned()).unwrap()
}

/// Files from someone who is not a saved friend: VirusTotal lookup before
/// accepting (mock), Defender after the download, EICAR stays in quarantine,
/// "accept without check", upload of an unknown program, skip during the
/// analysis, delete from quarantine, policy "never".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs internet (iroh) and writes EICAR for Windows Defender"]
async fn scan_flow() {
    use common::*;
    use huck::scan::{DefenderVerdict, Fate, KeyState, ScanResult, ScanWhen, Step, VtVerdict};

    let base = std::env::temp_dir().join(format!("huck-e2e-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let mock = start().await;

    let a = engine(&base, "a");
    let mut o = Options::new(base.join("b").join("data"));
    o.download_override = Some(base.join("b").join("downloads"));
    o.vt_base = Some(mock.base.clone());
    o.vt_per_minute = 1000;
    o.vt_poll_waits = Some(vec![Duration::from_secs(3); 4]);
    let b = Engine::open(o, tokio::runtime::Handle::current()).unwrap();
    b.start();
    let a_id = a.id().to_string();
    let b_dl = base.join("b").join("downloads");
    assert!(a.wait_online(Duration::from_secs(40)).await && b.wait_online(Duration::from_secs(40)).await);

    // key: stored with DPAPI, never in settings.json, checked against the mock
    b.set_vt_key(KEY);
    wait(&b, 20, "key works", |m| m.vt_key == KeyState::Ok).await;
    let raw = std::fs::read(base.join("b").join("data").join("vt.key")).unwrap();
    assert!(raw.starts_with(huck::secret::MAGIC) && !String::from_utf8_lossy(&raw).contains(KEY));
    assert!(!std::fs::read_to_string(base.join("b").join("data").join("settings.json")).unwrap().contains(KEY));
    let id_raw = std::fs::read(base.join("b").join("data").join("identity.key")).unwrap();
    assert!(id_raw.starts_with(huck::secret::MAGIC), "identity encrypted");
    eprintln!("[ok] key stored with DPAPI and checked; identity encrypted");

    // A knows B's code, B never accepts: A stays "someone new" for B
    let st = add(&a, &b.my_code(), 5).await;
    assert!(matches!(st, AddStatus::Sent(_)), "{st:?}");
    let src = base.join("src");
    std::fs::create_dir_all(&src).unwrap();

    // 1. clean file, unknown at VirusTotal (404) -> Defender clean -> Downloads
    let clip = src.join("clip.bin");
    write_random(&clip, 2 * 1024 * 1024);
    a.send_files(&b.id().to_string(), vec![clip.clone()]);
    let tid = wait_offer(&b, &a_id, "clip.bin").await;
    assert!(b.with(|m| m.contact(&a_id).map(|c| c.kind)) == Some(ContactKind::New));
    wait(&b, 30, "lookup clip", |m| m.transfer(tid).unwrap().files[0].vt == Some(VtVerdict::Unknown)).await;
    assert!(b.with(|m| m.transfer(tid).unwrap().scan_on));
    b.decide(tid, true);
    let t = wait_end(&b, tid, "clip received").await;
    assert_eq!(t.status, Status::Done);
    assert_eq!(t.files[0].defender, Some(DefenderVerdict::Clean));
    assert_eq!(t.files[0].scan, Some(ScanResult::Clean { by: "defender".into() }));
    let p = t.files[0].path.clone().unwrap();
    assert!(p.starts_with(&b_dl) && sha_file(&p) == sha_file(&clip));
    eprintln!("[ok] clean file from someone new: VirusTotal unknown, Defender clean, in Downloads");

    // 2. EICAR: VirusTotal (mock) knows it as a threat before accepting;
    //    accepted anyway, Defender flags it, it stays in quarantine
    let eicar_path = src.join("eicar.com");
    a.add_test_blob(eicar_path.clone(), eicar());
    mock.extra.lock().unwrap().insert(KNOWN_SHA_LOWER.to_string(), "bad");
    a.send_files(&b.id().to_string(), vec![eicar_path]);
    let tid = wait_offer(&b, &a_id, "eicar.com").await;
    wait(&b, 30, "lookup eicar", |m| m.transfer(tid).unwrap().files[0].vt.as_ref().is_some_and(|v| v.is_threat())).await;
    b.decide(tid, true);
    let t = wait_end(&b, tid, "eicar received").await;
    eprintln!("EICAR transfer: status {:?}, defender {:?}, scan {:?}, path {:?}", t.status, t.files[0].defender, t.files[0].scan, t.files[0].path);
    assert_eq!(t.status, Status::Quarantined);
    assert!(t.files[0].scan.as_ref().unwrap().is_threat());
    assert!(!files_in(&b_dl).iter().any(|p| p.file_name().unwrap() == "eicar.com"), "not in Downloads");
    if let Some(p) = &t.files[0].path {
        assert!(p.starts_with(base.join("b").join("data").join("quarantine-kept")));
        eprintln!("EICAR kept at {} (exists: {})", p.display(), p.exists());
    }
    let eicar_tid = tid;
    eprintln!("[ok] EICAR: VirusTotal threat before accepting, Defender threat after, stays in quarantine");

    // 3. accept without check: straight to Downloads, marked as skipped
    let photo = src.join("photo.bin");
    write_random(&photo, 300 * 1024);
    a.send_files(&b.id().to_string(), vec![photo.clone()]);
    let tid = wait_offer(&b, &a_id, "photo.bin").await;
    b.accept_unchecked(tid);
    let t = wait_end(&b, tid, "photo received").await;
    assert_eq!(t.status, Status::Done);
    assert_eq!(t.files[0].scan, Some(ScanResult::UserSkipped));
    assert!(t.files[0].path.as_ref().unwrap().starts_with(&b_dl));
    eprintln!("[ok] accept without check -> Downloads, 'not checked, skipped'");

    // 4. upload switched on: unknown program goes to VirusTotal (mock), analysis waited for
    let mut s = b.with(|m| m.settings.clone());
    s.vt_upload = true;
    b.set_settings(s);
    assert_eq!(b.with(|m| m.download_dir.clone()), b_dl, "settings never replace the test download folder");
    let tool = src.join("tool.exe");
    write_random(&tool, 1024 * 1024);
    a.send_files(&b.id().to_string(), vec![tool.clone()]);
    let tid = wait_offer(&b, &a_id, "tool.exe").await;
    wait(&b, 30, "lookup tool", |m| m.transfer(tid).unwrap().files[0].vt == Some(VtVerdict::Unknown)).await;
    b.decide(tid, true);
    let t = wait_end(&b, tid, "tool received").await;
    assert_eq!(t.status, Status::Done);
    assert_eq!(t.files[0].vt, Some(VtVerdict::Clean { total: 68, since: None, uploaded: true }));
    assert_eq!(mock.seen.uploads.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(t.files[0].path.as_ref().unwrap().starts_with(&b_dl));
    eprintln!("[ok] unknown program uploaded, analysis clean, in Downloads");

    // 5. skip while the upload/analysis runs: moved at once, marked as skipped
    let tool2 = src.join("tool2.exe");
    write_random(&tool2, 1024 * 1024);
    a.send_files(&b.id().to_string(), vec![tool2.clone()]);
    let tid = wait_offer(&b, &a_id, "tool2.exe").await;
    wait(&b, 30, "lookup tool2", |m| m.transfer(tid).unwrap().files[0].vt == Some(VtVerdict::Unknown)).await;
    b.decide(tid, true);
    wait(&b, 120, "upload phase", |m| {
        m.transfer(tid).and_then(|t| t.phase).is_some_and(|p| matches!(p.step, Step::Upload | Step::Analysis))
    })
    .await;
    let t0 = Instant::now();
    b.skip_scan(tid);
    let t = wait_end(&b, tid, "tool2 after skip").await;
    eprintln!("after skip: {:?} {:?} {:?} in {} ms", t.status, t.files[0].scan, t.files[0].path, t0.elapsed().as_millis());
    assert!(t0.elapsed() < Duration::from_secs(3), "skip is immediate");
    assert_eq!(t.status, Status::Done);
    assert_eq!(t.files[0].scan, Some(ScanResult::UserSkipped));
    assert!(t.files[0].path.as_ref().unwrap().starts_with(&b_dl));
    eprintln!("[ok] skip during the analysis: moved at once, 'not checked, skipped'");

    // 6. "release anyway" while Defender still blocks the file, then delete it
    b.release_kept(eicar_tid);
    wait(&b, 10, "release tried", |m| m.transfer(eicar_tid).unwrap().files[0].fate.is_some()).await;
    let f = b.with(|m| m.transfer(eicar_tid).unwrap().files[0].clone());
    eprintln!("release anyway -> {:?} {:?}", f.fate, f.path);
    assert!(matches!(f.fate, Some(Fate::Blocked) | Some(Fate::Gone)), "Defender blocks moving it: {:?}", f.fate);
    assert!(!files_in(&b_dl).iter().any(|p| p.file_name().unwrap() == "eicar.com"));
    if f.fate == Some(Fate::Blocked) {
        b.delete_kept(eicar_tid);
        wait(&b, 10, "deleted", |m| m.transfer(eicar_tid).unwrap().files[0].fate != Some(Fate::Blocked)).await;
    }
    let f = b.with(|m| m.transfer(eicar_tid).unwrap().files[0].clone());
    assert!(matches!(f.fate, Some(Fate::Deleted) | Some(Fate::Gone)) && f.path.is_none());
    let kept_left = files_in(&base.join("b").join("data").join("quarantine-kept"));
    assert!(kept_left.is_empty(), "quarantine-kept empty: {kept_left:?}");
    eprintln!("[ok] quarantine: release blocked by Defender, delete -> {:?}", f.fate);

    // 7. policy "never": nothing is checked, not even for someone new
    let mut s = b.with(|m| m.settings.clone());
    s.scan_when = ScanWhen::Never;
    b.set_settings(s);
    assert_eq!(b.with(|m| m.download_dir.clone()), b_dl);
    let doc = src.join("doc.bin");
    write_random(&doc, 100 * 1024);
    let lookups_before = mock.seen.count("GET /api/v3/files/");
    a.send_files(&b.id().to_string(), vec![doc]);
    let tid = wait_offer(&b, &a_id, "doc.bin").await;
    assert!(!b.with(|m| m.transfer(tid).unwrap().scan_on));
    b.decide(tid, true);
    let t = wait_end(&b, tid, "doc received").await;
    assert_eq!(t.files[0].scan, Some(ScanResult::Skipped));
    assert_eq!(mock.seen.count("GET /api/v3/files/"), lookups_before, "no lookup");
    eprintln!("[ok] policy 'never': no lookup, no scan");

    for e in [&a, &b] {
        e.shutdown().await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    for _ in 0..20 {
        if std::fs::remove_dir_all(&base).is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    assert!(!base.exists(), "throwaway folder removed");
}

const KNOWN_SHA_LOWER: &str = huck::scan::vt::KNOWN_SHA;

/// Every folder and file below `root` (relative, `/`), files with SHA-256.
fn tree(root: &Path) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            if p.is_dir() {
                out.push((format!("{rel}/"), None));
                stack.push(p);
            } else {
                out.push((rel, Some(sha_file(&p))));
            }
        }
    }
    out.sort();
    out
}

/// Folders over the real network: a nested tree with an empty sub folder,
/// umlauts and one bigger file arrives as the same tree; a second send lands
/// as "Name (1)"; a folder from someone new with EICAR inside stays in
/// quarantine as a whole and can be deleted from there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs internet (iroh) and writes EICAR for Windows Defender"]
async fn folder_flow() {
    use common::eicar;
    use huck::scan::Fate;

    let base = std::env::temp_dir().join(format!("huck-e2e-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let a = engine(&base, "a");
    let b = engine(&base, "b");
    let c = engine(&base, "c");
    let (a_id, b_id, c_id) = (a.id().to_string(), b.id().to_string(), c.id().to_string());
    for e in [&a, &b, &c] {
        assert!(e.wait_online(Duration::from_secs(40)).await, "online");
    }
    let st = add(&a, &b.my_code(), 5).await;
    assert!(matches!(st, AddStatus::Sent(_)), "{st:?}");
    wait(&b, 20, "request at b", |m| m.requests.iter().any(|r| r.id == a_id)).await;
    b.accept_request(&a_id);
    wait(&a, 40, "friends", |m| m.is_friend(&b_id)).await;

    // the tree: nested, an empty folder (with an empty folder inside), umlauts, 40 MB
    let src = base.join("src").join("Übungsordner Ä");
    for d in ["Kapitel 1/Bilder", "Kapitel 2", "Leer/Auch leer"] {
        std::fs::create_dir_all(src.join(d)).unwrap();
    }
    std::fs::write(src.join("Lies mich.txt"), "Ordner-Test").unwrap();
    std::fs::write(src.join("Kapitel 1").join("Größen.txt"), "äöü ß").unwrap();
    std::fs::write(src.join("Kapitel 2").join("leer.txt"), "").unwrap();
    write_random(&src.join("Kapitel 1").join("Bilder").join("groß.bin"), 40 * 1024 * 1024);
    let want = tree(&src);

    let b_dl = base.join("b").join("downloads");
    for (round, name) in [(0, "Übungsordner Ä"), (1, "Übungsordner Ä (1)")] {
        a.send_files(&b_id, vec![src.clone()]);
        wait(&b, 120, "folder offer at b", |m| {
            m.history.iter().filter(|t| t.peer == a_id && t.dir == Dir::In).count() > round && m.history.iter().any(|t| t.peer == a_id && t.status == Status::Waiting)
        })
        .await;
        let off = last_in(&b, &a_id).unwrap();
        assert_eq!(off.folders.len(), 1, "one folder");
        assert_eq!(off.folders[0].name, "Übungsordner Ä");
        assert_eq!(off.files.len(), 4);
        assert!(off.folders[0].dirs.iter().any(|d| d == "Übungsordner Ä/Leer/Auch leer"), "empty folders announced");
        assert_eq!(off.total_size(), 40 * 1024 * 1024 + 11 + 9);
        b.decide(off.id, true);
        let t = wait_end(&b, off.id, "folder received").await;
        assert_eq!(t.status, Status::Done, "{:?}", t.status);
        let dest = t.folders[0].path.clone().expect("folder path");
        assert_eq!(dest, b_dl.join(name));
        assert_eq!(tree(&dest), want, "same tree and hashes");
        assert!(t.files.iter().all(|f| f.path.as_ref().is_some_and(|p| p.starts_with(&dest) && p.is_file())));
        assert_eq!(t.shown_path(), Some(dest.clone()));
        wait(&a, 30, "a sees done", |m| m.history.iter().rev().find(|t| t.dir == Dir::Out).is_some_and(|t| t.status == Status::Done)).await;
    }
    assert!(!base.join("b").join("data").join("quarantine").read_dir().is_ok_and(|mut d| d.next().is_some()), "quarantine empty");
    eprintln!("[ok] folder tree arrives identical, second copy as \"Name (1)\"");

    // someone new (c knows b's code, b never accepts) sends a folder with EICAR inside
    let st = add(&c, &b.my_code(), 5).await;
    assert!(matches!(st, AddStatus::Sent(_)), "{st:?}");
    let evil = base.join("src").join("Spiel Mod");
    std::fs::create_dir_all(evil.join("bin")).unwrap();
    std::fs::write(evil.join("readme.txt"), "harmless").unwrap();
    let placeholder = evil.join("bin").join("eicar.com");
    std::fs::write(&placeholder, "placeholder").unwrap();
    c.add_test_blob(placeholder.clone(), eicar());
    c.send_files(&b_id, vec![evil.clone()]);
    wait(&b, 120, "evil offer", |m| m.history.iter().any(|t| t.peer == c_id && t.status == Status::Waiting)).await;
    let off = last_in(&b, &c_id).unwrap();
    assert!(off.scan_on, "someone new: scanned");
    b.decide(off.id, true);
    let t = wait_end(&b, off.id, "evil folder").await;
    assert_eq!(t.status, Status::Quarantined, "{:?}", t.status);
    assert!(t.folders[0].kept, "whole folder kept");
    assert!(!b_dl.join("Spiel Mod").exists(), "nothing in Downloads");
    let kept = t.folders[0].path.clone().unwrap();
    assert!(kept.starts_with(base.join("b").join("data").join("quarantine-kept")), "{}", kept.display());
    assert!(t.files.iter().any(|f| f.scan.as_ref().is_some_and(|s| s.is_threat())), "a threat named");
    assert!(t.shown_path().is_none(), "nothing to show in Downloads");
    eprintln!("[ok] folder with EICAR kept in quarantine as a whole: {:?}", t.files.iter().map(|f| (&f.name, &f.defender)).collect::<Vec<_>>());
    b.delete_kept(off.id);
    for _ in 0..300 {
        if b.with(|m| m.transfer(off.id).unwrap().files.iter().all(|f| f.fate == Some(Fate::Deleted))) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let t = b.with(|m| m.transfer(off.id).cloned()).unwrap();
    assert!(
        t.files.iter().all(|f| f.fate == Some(Fate::Deleted)),
        "deleted: {:?} {:?}",
        t.folders,
        t.files.iter().map(|f| (&f.name, &f.fate, &f.path, &f.scan)).collect::<Vec<_>>()
    );
    assert!(!kept.exists(), "kept folder removed");
    eprintln!("[ok] kept folder deleted");

    for e in [&a, &b, &c] {
        e.shutdown().await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _ = std::fs::remove_dir_all(&base);
}
