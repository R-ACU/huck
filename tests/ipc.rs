//! IPC between service and UI process over the named pipe: round trip of every
//! kind of message, foreign or broken messages, connection loss, squatting,
//! and the pipe's access list (current user only).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use huck::ipc::{self, Cmd, Event, RecvErr, Snapshot, ToService, ToUi, UiStatus};
use huck::model::*;
use huck::scan::{ScanPhase, Step};
use huck::update;

fn test_name(tag: &str) -> String {
    format!(r"\\.\pipe\huck-test-{tag}-{}-{}", std::process::id(), rand::random::<u32>())
}

/// Listener plus one connected client on a fresh pipe.
async fn pair(tag: &str) -> (ipc::Listener, tokio::net::windows::named_pipe::NamedPipeServer, tokio::net::windows::named_pipe::NamedPipeClient, String) {
    let name = test_name(tag);
    let mut l = ipc::Listener::bind(&name).expect("bind");
    let n2 = name.clone();
    let client = tokio::spawn(async move { ipc::connect(&n2, Duration::from_secs(5)).await.expect("connect") });
    let server = l.accept().await.expect("accept");
    let client = client.await.unwrap();
    (l, server, client, name)
}

async fn recv<T>(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Result<T, RecvErr>>) -> Result<T, RecvErr> {
    tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("timeout").expect("channel ended")
}

fn sample_model() -> Model {
    let mut m = Model {
        my_id: "me".into(),
        token: "00112233aabbccdd".into(),
        download_dir: PathBuf::from(r"C:\Users\x\Downloads\Huck"),
        ..Model::default()
    };
    m.contacts.push(Contact {
        id: "peer".into(),
        name: "Jonas Ü".into(),
        kind: ContactKind::Friend,
        added: chrono::Local::now(),
        token: None,
        notify_pending: false,
    });
    m.presence.insert("peer".into(), Presence { online: true, relay: Some(false), checked: None });
    m.add_status = Some(AddStatus::Sent("Jonas".into()));
    m.history.push(Transfer {
        id: 7,
        peer: "peer".into(),
        dir: Dir::In,
        files: vec![FileItem {
            name: "clip ä.mp4".into(),
            size: 1234,
            sha256: "ab".repeat(32),
            path: None,
            scan: None,
            vt: None,
            defender: None,
            fate: None,
            rel: None,
        }],
        at: chrono::Local::now(),
        status: Status::Verifying,
        progress: Some(Progress { done: 1000, total: 1234, speed: 55.5 }),
        scan_on: true,
        phase: Some(ScanPhase { step: Step::Defender, index: 0, count: 1 }),
        folders: Vec::new(),
    });
    m
}

#[tokio::test]
async fn round_trip() {
    let (_l, server, client, _) = pair("rt").await;
    // both ends see the other process (here: ourselves)
    assert_eq!(ipc::server_pid(&client), Some(std::process::id()));
    assert_eq!(ipc::client_pid(&server), Some(std::process::id()));
    let mut s = ipc::spawn_conn::<_, ToService>(server);
    let mut c = ipc::spawn_conn::<_, ToUi>(client);

    // UI -> service
    let up = vec![
        ToService::Hello { proto: ipc::PROTO, pid: 42 },
        ToService::Cmd { seq: 1, cmd: Cmd::SetSettings(Settings::default()) },
        ToService::Cmd {
            seq: 2,
            cmd: Cmd::SendFiles {
                pid: "peer".into(),
                paths: vec![PathBuf::from(r"C:\Temp\Größe ä.bin"), PathBuf::from(r"D:\x y\z.zip")],
            },
        },
        ToService::Cmd { seq: 3, cmd: Cmd::Decide { tid: 7, accept: true } },
        ToService::Cmd { seq: 4, cmd: Cmd::UpdateInstall },
        ToService::Status(UiStatus { idle: true, window: false, popup: false, looking: Some("peer".into()), ev_seen: 9 }),
    ];
    for m in &up {
        c.tx.send(ipc::encode(m).unwrap()).unwrap();
    }
    for m in &up {
        assert_eq!(&recv(&mut s.rx).await.unwrap(), m);
    }

    // service -> UI: snapshot with live progress, events, quit
    let model = sample_model();
    let mut unread = HashMap::new();
    unread.insert("peer".to_string(), 2);
    let snap = Snapshot {
        live: ipc::live_of(&model),
        model: model.clone(),
        update: update::State {
            phase: update::Phase::Downloading { done: 5, total: 10 },
            ..update::State::default()
        },
        vt_key: "k".repeat(64),
        unread: unread.clone(),
        ack: 4,
    };
    s.tx.send(ipc::encode(&ToUi::Hello { proto: ipc::PROTO, pid: 1, data_dir: PathBuf::from(r"C:\d") }).unwrap()).unwrap();
    s.tx.send(ipc::encode(&ToUi::State(Box::new(snap))).unwrap()).unwrap();
    s.tx.send(ipc::encode(&ToUi::Event { seq: 3, ev: Event::Notice(Notice::Offer(7)) }).unwrap()).unwrap();
    s.tx.send(ipc::encode(&ToUi::Event { seq: 4, ev: Event::Show }).unwrap()).unwrap();
    s.tx.send(ipc::encode(&ToUi::Event { seq: 5, ev: Event::Popup { tray: Some([1800, 1040, 1824, 1080]) } }).unwrap()).unwrap();
    s.tx.send(ipc::encode(&ToUi::Event { seq: 6, ev: Event::Settings }).unwrap()).unwrap();
    s.tx.send(ipc::encode(&ToUi::Quit).unwrap()).unwrap();

    assert!(matches!(recv(&mut c.rx).await.unwrap(), ToUi::Hello { proto: ipc::PROTO, pid: 1, .. }));
    let ToUi::State(got) = recv(&mut c.rx).await.unwrap() else { panic!("no state") };
    let mut m = got.model;
    // progress and scan step are not part of the stored history, they come as `live`
    assert!(m.history[0].progress.is_none());
    ipc::apply_live(&mut m, &got.live);
    let t = &m.history[0];
    assert_eq!(t.progress, model.history[0].progress);
    assert_eq!(t.phase, model.history[0].phase);
    assert_eq!(t.status, Status::Verifying);
    assert_eq!(t.files[0].name, "clip ä.mp4");
    assert_eq!(m.contacts[0].name, "Jonas Ü");
    assert!(m.online("peer"));
    assert_eq!(m.add_status, Some(AddStatus::Sent("Jonas".into())));
    assert_eq!(got.update.phase, update::Phase::Downloading { done: 5, total: 10 });
    assert_eq!((got.ack, got.unread, got.vt_key.len()), (4, unread, 64));
    assert!(matches!(recv(&mut c.rx).await.unwrap(), ToUi::Event { seq: 3, ev: Event::Notice(Notice::Offer(7)) }));
    assert!(matches!(recv(&mut c.rx).await.unwrap(), ToUi::Event { seq: 4, ev: Event::Show }));
    assert!(matches!(recv(&mut c.rx).await.unwrap(), ToUi::Event { seq: 5, ev: Event::Popup { tray: Some([1800, 1040, 1824, 1080]) } }));
    assert!(matches!(recv(&mut c.rx).await.unwrap(), ToUi::Event { seq: 6, ev: Event::Settings }));
    assert!(matches!(recv(&mut c.rx).await.unwrap(), ToUi::Quit));
}

/// Raw bytes into a fresh connection; the service side must reject them with
/// an error (never panic, never allocate a huge buffer) and close the pipe.
async fn reject(l: &mut ipc::Listener, name: &str, bytes: Vec<u8>) -> RecvErr {
    let n2 = name.to_string();
    let client = tokio::spawn(async move { ipc::connect(&n2, Duration::from_secs(5)).await.expect("connect") });
    let server = l.accept().await.expect("accept");
    let mut client = client.await.unwrap();
    let mut s = ipc::spawn_conn::<_, ToService>(server);
    client.write_all(&bytes).await.unwrap();
    let err = recv(&mut s.rx).await.expect_err("garbage accepted");
    // the reader stopped: nothing more comes out of this connection
    assert!(tokio::time::timeout(Duration::from_secs(5), s.rx.recv()).await.unwrap().is_none());
    // dropping the connection closes the pipe for the client
    drop(s);
    let mut c = ipc::spawn_conn::<_, ToUi>(client);
    assert!(matches!(recv(&mut c.rx).await, Err(RecvErr::Closed)));
    err
}

fn frame(json: &[u8]) -> Vec<u8> {
    let mut b = (json.len() as u32).to_le_bytes().to_vec();
    b.extend_from_slice(json);
    b
}

#[tokio::test]
async fn foreign_or_broken_messages() {
    let name = test_name("bad");
    let mut l = ipc::Listener::bind(&name).expect("bind");
    assert!(matches!(reject(&mut l, &name, frame(b"not json at all")).await, RecvErr::Bad(_)));
    // valid JSON, unknown message
    assert!(matches!(reject(&mut l, &name, frame(br#"{"t":"format_disk","path":"C:\\"}"#)).await, RecvErr::Bad(_)));
    // known message, unknown command
    assert!(matches!(reject(&mut l, &name, frame(br#"{"t":"cmd","seq":1,"cmd":{"c":"run_exe","v":"calc"}}"#)).await, RecvErr::Bad(_)));
    // huge length prefix: refused before reading or allocating
    let mut huge = u32::MAX.to_le_bytes().to_vec();
    huge.extend_from_slice(b"xx");
    assert!(matches!(reject(&mut l, &name, huge).await, RecvErr::TooLarge(n) if n == u32::MAX as usize));
    // cut off in the middle of a message
    let mut cut = frame(br#"{"t":"hello","proto":1,"pid":1}"#);
    cut.truncate(10);
    let n2 = name.clone();
    let client = tokio::spawn(async move { ipc::connect(&n2, Duration::from_secs(5)).await.unwrap() });
    let server = l.accept().await.unwrap();
    let mut client = client.await.unwrap();
    let mut s = ipc::spawn_conn::<_, ToService>(server);
    client.write_all(&cut).await.unwrap();
    drop(client);
    assert!(matches!(recv(&mut s.rx).await, Err(RecvErr::Closed)));

    // the listener still serves a well-behaved client afterwards
    let n2 = name.clone();
    let client = tokio::spawn(async move { ipc::connect(&n2, Duration::from_secs(5)).await.unwrap() });
    let server = l.accept().await.unwrap();
    let c = ipc::spawn_conn::<_, ToUi>(client.await.unwrap());
    let mut s = ipc::spawn_conn::<_, ToService>(server);
    let hello = ToService::Hello { proto: ipc::PROTO, pid: 1 };
    c.tx.send(ipc::encode(&hello).unwrap()).unwrap();
    assert_eq!(recv(&mut s.rx).await.unwrap(), hello);
}

#[tokio::test]
async fn connection_loss() {
    // UI goes away (crash): the service side sees `Closed`
    let (mut l, server, client, name) = pair("loss").await;
    let mut s = ipc::spawn_conn::<_, ToService>(server);
    let c = ipc::spawn_conn::<_, ToUi>(client);
    c.tx.send(ipc::encode(&ToService::Hello { proto: ipc::PROTO, pid: 1 }).unwrap()).unwrap();
    assert!(recv(&mut s.rx).await.is_ok());
    drop(c);
    assert!(matches!(recv(&mut s.rx).await, Err(RecvErr::Closed)));
    // sending into the dead pipe does not panic; the writer just stops
    let _ = s.tx.send(ipc::encode(&ToUi::Quit).unwrap());

    // service goes away: the UI side sees `Closed` (and would end)
    let n2 = name.clone();
    let client = tokio::spawn(async move { ipc::connect(&n2, Duration::from_secs(5)).await.unwrap() });
    let server = l.accept().await.unwrap();
    let mut c = ipc::spawn_conn::<_, ToUi>(client.await.unwrap());
    let s = ipc::spawn_conn::<_, ToService>(server);
    s.tx.send(ipc::encode(&ToUi::Quit).unwrap()).unwrap();
    assert!(matches!(recv(&mut c.rx).await, Ok(ToUi::Quit)));
    drop(s);
    assert!(matches!(recv(&mut c.rx).await, Err(RecvErr::Closed)));

    // nobody listening: connecting fails after the timeout instead of hanging
    drop(l);
    let t = std::time::Instant::now();
    assert!(ipc::connect(&name, Duration::from_millis(300)).await.is_err());
    assert!(t.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn first_instance_and_access_list() {
    let name = test_name("acl");
    let l = ipc::Listener::bind(&name).expect("bind");
    // a second service (or a squatter that came first) cannot take the name
    assert!(ipc::Listener::bind(&name).is_err());
    drop(l);

    // the DACL has exactly one entry: the current user
    let server = ipc::create_server(&name, true).expect("create");
    let sddl = dacl_of(&server);
    let sid = ipc::current_user_sid().expect("sid");
    assert!(sddl.starts_with("D:P("), "{sddl}");
    assert_eq!(sddl.matches("(A;").count(), 1, "{sddl}");
    assert!(sddl.ends_with(&format!(";;;{sid})")), "{sddl}");

    // pipe names differ per data folder
    assert_ne!(ipc::pipe_name(std::path::Path::new(r"C:\a")), ipc::pipe_name(std::path::Path::new(r"C:\b")));
    assert!(ipc::pipe_name(std::path::Path::new(r"C:\a")).starts_with(r"\\.\pipe\"));
}

fn dacl_of(p: &tokio::net::windows::named_pipe::NamedPipeServer) -> String {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{LocalFree, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
    };
    use windows::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let r = GetSecurityInfo(HANDLE(p.as_raw_handle()), SE_KERNEL_OBJECT, DACL_SECURITY_INFORMATION, None, None, None, None, Some(&mut sd));
        assert!(r.is_ok(), "GetSecurityInfo {r:?}");
        let mut s = windows::core::PWSTR::null();
        ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, DACL_SECURITY_INFORMATION, &mut s, None).unwrap();
        let out = s.to_string().unwrap();
        let _ = LocalFree(Some(HLOCAL(s.0 as *mut _)));
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        out
    }
}
