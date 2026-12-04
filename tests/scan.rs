//! Virus scan without a real VirusTotal key: the client against a local mock
//! server (clean, threat, 404, 429, bad key, upload plus analysis).
//!
//!     cargo test --test scan
//!
//! The Defender test writes the EICAR test file into a throwaway folder under
//! %TEMP% and lets Windows Defender scan it (Defender shows its own
//! "threat found" notice). Therefore ignored by default:
//!
//!     cargo test --test scan -- --ignored --nocapture

mod common;

use common::*;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use huck::scan::vt::{Client, VtErr, KNOWN_SHA};
use huck::scan::{defender, DefenderVerdict, VtVerdict};

#[test]
fn eicar_hash_is_the_known_one() {
    assert_eq!(eicar().len(), 68);
    assert_eq!(sha256_hex(&eicar()), KNOWN_SHA);
}

#[tokio::test]
async fn lookups_against_mock() {
    let mock = start().await;
    let vt = Client::new(Some(mock.base.clone()), None);
    let c = CancellationToken::new();

    assert_eq!(vt.lookup(CLEAN_SHA, &c).await, VtVerdict::NoKey, "no key, no request");
    assert_eq!(mock.seen.count("GET"), 0);

    vt.set_key(Some(KEY.into()));
    assert_eq!(
        vt.lookup(CLEAN_SHA, &c).await,
        VtVerdict::Clean { total: 71, since: Some(2025), uploaded: false }
    );
    assert_eq!(
        vt.lookup(BAD_SHA, &c).await,
        VtVerdict::Threat { positives: 34, total: 71, name: "trojan.wacatac/test".into() }
    );
    let unknown = "4".repeat(64);
    assert_eq!(vt.lookup(&unknown, &c).await, VtVerdict::Unknown, "404");
    assert_eq!(vt.lookup(BUSY_SHA, &c).await, VtVerdict::Busy, "429");
    // answers are cached: a second lookup of the clean file sends nothing
    let before = mock.seen.count("GET /api/v3/files/");
    vt.lookup(CLEAN_SHA, &c).await;
    assert_eq!(mock.seen.count("GET /api/v3/files/"), before);

    // the 429 filled the minute: the next request has to wait in the queue
    let c2 = CancellationToken::new();
    let c3 = c2.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        c3.cancel();
    });
    assert_eq!(vt.lookup(&"5".repeat(64), &c2).await, VtVerdict::NotChecked, "queued until canceled");
    eprintln!("[ok] clean, threat, 404, 429, cache, queue after 429");
}

#[tokio::test]
async fn key_check_against_mock() {
    let mock = start().await;
    let vt = Client::new(Some(mock.base.clone()), None);
    assert_eq!(vt.check_key(KEY).await, Ok(()));
    assert_eq!(vt.check_key(&"f".repeat(64)).await, Err(VtErr::BadKey));
    vt.set_key(Some("f".repeat(64)));
    assert_eq!(vt.lookup(CLEAN_SHA, &CancellationToken::new()).await, VtVerdict::BadKey);
    eprintln!("[ok] key works / key invalid");
}

#[tokio::test]
async fn upload_and_analysis_against_mock() {
    let mock = start().await;
    let vt = Client::new(Some(mock.base.clone()), None).with_poll_waits(vec![Duration::from_millis(50); 3]);
    vt.set_key(Some(KEY.into()));
    let dir = std::env::temp_dir().join(format!("huck-scan-upload-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("tool.exe");
    std::fs::write(&f, vec![7u8; 100_000]).unwrap();
    let c = CancellationToken::new();
    let id = vt.upload(&f, "tool.exe", &c).await.expect("upload");
    assert_eq!(id, "an-1");
    assert_eq!(mock.seen.uploads.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(mock.seen.upload_bytes.load(std::sync::atomic::Ordering::SeqCst) > 100_000, "file went up as multipart");
    let v = vt.analysis(&id, &c).await;
    assert_eq!(v, VtVerdict::Clean { total: 68, since: None, uploaded: true });
    assert_eq!(mock.seen.count("GET /api/v3/analyses/"), 2, "queued, then completed");
    std::fs::remove_dir_all(&dir).unwrap();
    eprintln!("[ok] upload, analysis polled until completed");
}

#[test]
fn defender_reports_missing_file_as_removed() {
    let Some(exe) = defender::find() else {
        eprintln!("Defender not installed, skipped");
        return;
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let gone = std::env::temp_dir().join("huck-does-not-exist-7f3a.bin");
    let v = rt.block_on(defender::scan(&exe, &gone, &CancellationToken::new()));
    assert_eq!(v, Some(DefenderVerdict::Removed));
}

/// Real Windows Defender on a clean file and on EICAR, in a throwaway folder.
#[tokio::test]
#[ignore = "writes the EICAR test file; Windows Defender reacts with its own notice"]
async fn defender_eicar() {
    let Some(exe) = defender::find() else {
        panic!("MpCmdRun.exe not found");
    };
    eprintln!("MpCmdRun: {}", exe.display());
    let dir = std::env::temp_dir().join(format!("huck-eicar-{}-{}", std::process::id(), chrono::Local::now().format("%H%M%S")));
    std::fs::create_dir_all(&dir).unwrap();
    let clean = dir.join("clean.txt");
    std::fs::write(&clean, b"just text").unwrap();
    let c = CancellationToken::new();
    let t0 = std::time::Instant::now();
    let v = defender::scan(&exe, &clean, &c).await;
    eprintln!("clean file: {v:?} in {} ms", t0.elapsed().as_millis());
    assert_eq!(v, Some(DefenderVerdict::Clean));

    let q = dir.join("q");
    std::fs::create_dir_all(&q).unwrap();
    let bad = q.join("0.part");
    std::fs::write(&bad, eicar()).unwrap();
    eprintln!("EICAR written, exists: {}", bad.exists());
    let readable = std::fs::read(&bad).is_ok();
    eprintln!("EICAR readable right after writing: {readable} (real-time protection blocks reading when false)");
    let t0 = std::time::Instant::now();
    let v = defender::scan(&exe, &bad, &c).await;
    eprintln!("EICAR: {v:?} in {} ms, file still there: {}", t0.elapsed().as_millis(), bad.exists());
    match &v {
        Some(DefenderVerdict::Threat { name }) => assert!(name.to_lowercase().contains("eicar"), "{name}"),
        Some(DefenderVerdict::Removed) => eprintln!("real-time protection removed the file before the scan"),
        other => panic!("expected a threat, got {other:?}"),
    }
    // moving a flagged file (what Huck does to keep it in quarantine)
    let kept = dir.join("kept");
    let moved = huck::transfer::move_unique(&bad, &kept, "eicar.com");
    eprintln!("file move after scan: {moved:?}");
    let r = std::fs::rename(&q, &kept);
    eprintln!("folder rename after scan: {r:?}, inside: {:?}", std::fs::read_dir(&kept).map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name()).collect::<Vec<_>>()));
    let bad = if r.is_ok() { kept.join("0.part") } else { bad };
    // skip: a cancel stops the scan at once
    let c2 = CancellationToken::new();
    c2.cancel();
    if bad.exists() {
        assert_eq!(defender::scan(&exe, &bad, &c2).await, None);
    }
    for i in 0..20 {
        if std::fs::remove_dir_all(&dir).is_ok() {
            break;
        }
        if i == 19 {
            eprintln!("could not remove {} yet", dir.display());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    eprintln!("[ok] Defender: clean file clean, EICAR flagged");
}
