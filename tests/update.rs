//! Self-update against a local mock of the GitHub releases API, never GitHub.
//! The "exe" being replaced is a dummy file in a throwaway folder under %TEMP%.
//!
//!     cargo test --test update

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use huck::update::{self, Config, Fail, Phase, Updater, Version};

const SECRET: [u8; 32] = [42u8; 32];

#[derive(Default)]
struct Routes {
    /// path -> (status, body)
    map: HashMap<String, (u16, Vec<u8>)>,
    /// every requested path, in order
    seen: Vec<String>,
}

struct Mock {
    base: String,
    routes: Arc<Mutex<Routes>>,
}

impl Mock {
    async fn start() -> Mock {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let routes = Arc::new(Mutex::new(Routes::default()));
        let r = routes.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = l.accept().await else { return };
                let r = r.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&buf).to_string();
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let (status, body) = {
                        let mut g = r.lock().unwrap();
                        g.seen.push(path.clone());
                        g.map.get(&path).cloned().unwrap_or((404, b"{\"message\":\"Not Found\"}".to_vec()))
                    };
                    let resp = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.write_all(&body).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        Mock { base, routes }
    }

    fn set(&self, path: &str, status: u16, body: impl Into<Vec<u8>>) {
        self.routes.lock().unwrap().map.insert(path.into(), (status, body.into()));
    }

    fn count(&self, prefix: &str) -> usize {
        self.routes.lock().unwrap().seen.iter().filter(|p| p.starts_with(prefix)).count()
    }

    /// A release `tag` with the exe and (optionally) a signature file.
    fn release(&self, tag: &str, exe: &[u8], sig: Option<String>) {
        let asset = huck::brand::UPDATE_ASSET;
        let mut assets = vec![format!(
            r#"{{"name":"{asset}","browser_download_url":"{}/dl/{asset}","size":{}}}"#,
            self.base,
            exe.len()
        )];
        if let Some(sig) = sig {
            assets.push(format!(r#"{{"name":"{asset}.sig","browser_download_url":"{}/dl/{asset}.sig","size":{}}}"#, self.base, sig.len()));
            self.set(&format!("/dl/{asset}.sig"), 200, sig);
        }
        let json = format!(
            r#"{{"tag_name":"{tag}","body":"- Faster\n- Nicer","draft":false,"prerelease":false,"assets":[{}]}}"#,
            assets.join(",")
        );
        self.set(&latest_path(), 200, json);
        self.set(&format!("/dl/{asset}"), 200, exe.to_vec());
    }
}

fn latest_path() -> String {
    format!("/repos/{}/{}/releases/latest", huck::brand::UPDATE_OWNER, huck::brand::UPDATE_REPO)
}

/// Throwaway folder with a dummy "exe".
fn dummy_exe(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("huck-update-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("huck.exe");
    std::fs::write(&exe, b"OLD EXE 0.1.0").unwrap();
    (dir, exe)
}

fn updater(api: &str, exe: &Path, current: &str) -> Updater {
    let cfg = Config {
        api: api.into(),
        owner: huck::brand::UPDATE_OWNER.into(),
        repo: huck::brand::UPDATE_REPO.into(),
        public_key: update::parse_hex32(&update::public_hex(&SECRET)).unwrap(),
        current: Version::parse(current).unwrap(),
        exe: exe.to_path_buf(),
    };
    // auto off: the tests drive every check themselves
    Updater::start(cfg, tokio::runtime::Handle::current(), false)
}

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

#[tokio::test]
async fn newer_and_signed_is_installed() {
    let mock = Mock::start().await;
    let new_exe = b"NEW EXE 0.1.1".to_vec();
    mock.release("v0.1.1", &new_exe, Some(update::sign(&SECRET, &v("0.1.1"), &new_exe)));
    let (dir, exe) = dummy_exe("ok");
    let u = updater(&mock.base, &exe, "0.1.0");
    u.check(false).await;
    let st = u.state();
    assert_eq!(st.phase, Phase::Available);
    let rel = st.release.clone().unwrap();
    assert_eq!(rel.version, v("0.1.1"));
    assert_eq!(rel.notes, "- Faster\n- Nicer");
    assert!(st.available());
    u.install_inner().await;
    assert_eq!(u.state().phase, Phase::Restart);
    assert_eq!(std::fs::read(&exe).unwrap(), new_exe);
    assert_eq!(std::fs::read(update::old_path(&exe)).unwrap(), b"OLD EXE 0.1.0");
    assert!(!update::new_path(&exe).exists());
    // the new process cannot start: the old exe comes back
    u.restart_failed();
    assert_eq!(u.state().phase, Phase::Failed(Fail::Restart));
    assert_eq!(std::fs::read(&exe).unwrap(), b"OLD EXE 0.1.0");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn wrong_signature_is_refused() {
    let mock = Mock::start().await;
    let new_exe = b"NEW EXE 0.1.1".to_vec();
    // signed by another key, and a signature of other bytes with the right key
    let cases = [
        ("other-key", update::sign(&[9u8; 32], &v("0.1.1"), &new_exe)),
        ("other-bytes", update::sign(&SECRET, &v("0.1.1"), b"something else")),
        ("other-version", update::sign(&SECRET, &v("0.1.0"), &new_exe)),
        ("garbage", "not a signature".to_string()),
    ];
    for (name, sig) in cases {
        mock.release("v0.1.1", &new_exe, Some(sig));
        let (dir, exe) = dummy_exe(name);
        let u = updater(&mock.base, &exe, "0.1.0");
        u.check(false).await;
        assert_eq!(u.state().phase, Phase::Available, "{name}");
        u.install_inner().await;
        assert_eq!(u.state().phase, Phase::Failed(Fail::BadSignature), "{name}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"OLD EXE 0.1.0", "{name}");
        assert!(!update::old_path(&exe).exists() && !update::new_path(&exe).exists(), "{name}");
        // the failure stays visible after the next automatic check
        u.check(false).await;
        assert_eq!(u.state().phase, Phase::Failed(Fail::BadSignature), "{name}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[tokio::test]
async fn unsigned_is_refused_without_download() {
    let mock = Mock::start().await;
    mock.release("v0.2.0", b"NEW", None);
    let (dir, exe) = dummy_exe("unsigned");
    let u = updater(&mock.base, &exe, "0.1.0");
    u.check(false).await;
    u.install_inner().await;
    assert_eq!(u.state().phase, Phase::Failed(Fail::Unsigned));
    assert_eq!(mock.count("/dl/"), 0, "nothing downloaded");
    assert_eq!(std::fs::read(&exe).unwrap(), b"OLD EXE 0.1.0");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn same_or_older_version_does_nothing() {
    let mock = Mock::start().await;
    let (dir, exe) = dummy_exe("same");
    for tag in ["v0.1.0", "0.0.9", "v0.1.0-rc.1"] {
        mock.release(tag, b"X", Some(update::sign(&SECRET, &v(tag), b"X")));
        let u = updater(&mock.base, &exe, "0.1.0");
        u.check(false).await;
        let st = u.state();
        assert_eq!(st.phase, Phase::UpToDate, "{tag}");
        assert!(st.release.is_none() && !st.available(), "{tag}");
    }
    assert_eq!(mock.count("/dl/"), 0);
    assert_eq!(std::fs::read(&exe).unwrap(), b"OLD EXE 0.1.0");
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn no_release_and_no_network_stay_quiet() {
    // 404 (no release yet / repo missing), 403 (rate limit), broken JSON
    let mock = Mock::start().await;
    let (dir, exe) = dummy_exe("quiet");
    for (status, body) in [(404u16, "{}"), (403, "{}"), (200, "not json"), (200, r#"{"tag_name":"latest"}"#)] {
        mock.set(&latest_path(), status, body);
        let u = updater(&mock.base, &exe, "0.1.0");
        u.check(false).await;
        let st = u.state();
        assert_eq!(st.phase, Phase::Idle, "{status} {body}");
        assert!(!st.manual_failed);
    }
    // no network at all: nothing listens on this port
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    let u = updater(&dead, &exe, "0.1.0");
    u.check(false).await;
    assert_eq!(u.state().phase, Phase::Idle);
    assert!(!u.state().manual_failed);
    // a check the user started by hand only notes it quietly
    u.check(true).await;
    assert_eq!(u.state().phase, Phase::Idle);
    assert!(u.state().manual_failed);
    // an update known from earlier stays offered while offline
    let mock2 = Mock::start().await;
    mock2.release("v0.3.0", b"Y", Some(update::sign(&SECRET, &v("0.3.0"), b"Y")));
    let u = updater(&mock2.base, &exe, "0.1.0");
    u.check(false).await;
    mock2.set(&latest_path(), 500, "{}");
    u.check(false).await;
    assert_eq!(u.state().phase, Phase::Available);
    assert_eq!(std::fs::read(&exe).unwrap(), b"OLD EXE 0.1.0");
    std::fs::remove_dir_all(dir).unwrap();
}
