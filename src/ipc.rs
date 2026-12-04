//! Local IPC between the background service and the UI process.
//!
//! One named pipe per Windows user and data folder
//! (`\\.\pipe\<App>.<user>.<folder>`). Its security descriptor grants access to
//! the current user only, remote clients are rejected, and the service creates
//! it as the first instance (a squatted name makes the service fail instead of
//! talking to a stranger). Messages are length-prefixed JSON: u32 little endian
//! plus the JSON bytes, at most [`MAX_MSG`].
//!
//! The UI keeps no truth of its own: the service sends [`Snapshot`]s and
//! [`Event`]s, the UI sends [`Cmd`]s and its [`UiStatus`] back.

use crate::model::{Model, Notice, Progress, Settings};

use crate::scan::ScanPhase;
use crate::update;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// Bumped on every incompatible change of the messages below.
pub const PROTO: u32 = 2;
/// Largest message (a snapshot with a long history stays far below).
pub const MAX_MSG: usize = 32 * 1024 * 1024;

// ===================================================================== messages

/// UI process -> service.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToService {
    /// First message on every connection.
    Hello { proto: u32, pid: u32 },
    /// `seq` counts up per connection; `Snapshot::ack` reports the last one applied.
    Cmd { seq: u64, cmd: Cmd },
    Status(UiStatus),
}

/// What the UI process is showing, sent whenever it changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiStatus {
    /// Main window closed, no notification on screen, no file dialog open.
    pub idle: bool,
    /// Main window visible (also when minimized).
    pub window: bool,
    /// The tray popup is open.
    #[serde(default)]
    pub popup: bool,
    /// Contact whose history is on screen in a focused window: their new files count as read.
    pub looking: Option<String>,
    /// Highest event number the UI has taken in. The service only lets an idle
    /// UI end when nothing it sent is still on the way.
    pub ev_seen: u64,
}

/// Commands from the UI; each maps to one `Engine` or `Updater` call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "c", content = "v", rename_all = "snake_case")]
pub enum Cmd {
    Decide { tid: u64, accept: bool },
    AcceptUnchecked(u64),
    SkipScan(u64),
    Cancel(u64),
    DeleteKept(u64),
    ReleaseKept(u64),
    Block(String),
    Unblock(String),
    SaveContact(String),
    RemoveContact(String),
    AcceptRequest(String),
    DeclineRequest(String),
    AddFriend(String),
    ClearAddStatus,
    RenewCode,
    SetSettings(Settings),
    SetVtKey(String),
    SendFiles { pid: String, paths: Vec<PathBuf> },
    RefreshPresence,
    /// The user looked at this contact: drop its unread count.
    MarkRead(String),
    UpdateCheck,
    UpdateInstall,
    UpdateAuto(bool),
}

/// Service -> UI process.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToUi {
    /// Answer to `ToService::Hello`.
    Hello { proto: u32, pid: u32, data_dir: PathBuf },
    State(Box<Snapshot>),
    /// Numbered so the service knows when the UI has seen everything.
    Event { seq: u64, ev: Event },
    /// End the UI process now.
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "e", content = "v", rename_all = "snake_case")]
pub enum Event {
    Notice(Notice),
    /// "Open Huck" in the tray menu, second start: bring the main window up.
    Show,
    /// "Settings" in the tray menu: main window with the settings.
    Settings,
    /// Left click on the tray icon: open the popup above the tray (or close
    /// it when it is open). `tray`: the icon's rectangle in physical pixels
    /// (left, top, right, bottom), if Windows told us.
    Popup { tray: Option<[i32; 4]> },
}

/// Everything the UI shows.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub model: Model,
    /// Progress and scan step of running transfers (not part of the stored history).
    pub live: Vec<Live>,
    pub update: update::State,
    /// Stored VirusTotal key (settings field behind the eye).
    pub vt_key: String,
    /// Finished incoming transfers per contact the user has not looked at yet.
    pub unread: HashMap<String, usize>,
    /// Last command applied (`ToService::Cmd::seq`).
    pub ack: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Live {
    pub id: u64,
    pub progress: Option<Progress>,
    pub phase: Option<ScanPhase>,
}

/// Live fields of the transfers that have any.
pub fn live_of(m: &Model) -> Vec<Live> {
    m.history
        .iter()
        .filter(|t| t.progress.is_some() || t.phase.is_some())
        .map(|t| Live {
            id: t.id,
            progress: t.progress.clone(),
            phase: t.phase,
        })
        .collect()
}

/// Put the live fields back into the transfers (UI side).
pub fn apply_live(m: &mut Model, live: &[Live]) {
    for l in live {
        if let Some(t) = m.transfer_mut(l.id) {
            t.progress = l.progress.clone();
            t.phase = l.phase;
        }
    }
}

// ===================================================================== framing

#[derive(Debug)]
pub enum RecvErr {
    /// The other side closed the pipe (or it broke).
    Closed,
    /// Length prefix above `MAX_MSG`; nothing was read past it.
    TooLarge(usize),
    /// Not JSON, or a message this side does not know.
    Bad(String),
}

impl std::fmt::Display for RecvErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RecvErr::Closed => f.write_str("pipe closed"),
            RecvErr::TooLarge(n) => write!(f, "message too large ({n} bytes)"),
            RecvErr::Bad(e) => write!(f, "bad message: {e}"),
        }
    }
}

/// One frame: u32 little endian length plus JSON.
pub fn encode<T: Serialize>(v: &T) -> io::Result<Vec<u8>> {
    let json = serde_json::to_vec(v).map_err(io::Error::other)?;
    if json.len() > MAX_MSG {
        return Err(io::Error::other("message too large"));
    }
    let mut buf = Vec::with_capacity(4 + json.len());
    buf.extend_from_slice(&(json.len() as u32).to_le_bytes());
    buf.extend_from_slice(&json);
    Ok(buf)
}

pub async fn write_msg<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, v: &T) -> io::Result<()> {
    let b = encode(v)?;
    w.write_all(&b).await?;
    w.flush().await
}

pub async fn read_msg<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R) -> Result<T, RecvErr> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await.map_err(|_| RecvErr::Closed)?;
    let n = u32::from_le_bytes(len) as usize;
    if n > MAX_MSG {
        return Err(RecvErr::TooLarge(n));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).await.map_err(|_| RecvErr::Closed)?;
    serde_json::from_slice(&buf).map_err(|e| RecvErr::Bad(e.to_string()))
}

/// A connected pipe: `tx` takes frames from [`encode`], `rx` yields decoded
/// messages, then one `Err` (closed, too large, bad message) and ends. The pipe
/// closes once the `Conn` and every clone of `tx` are dropped.
pub struct Conn<In> {
    pub tx: UnboundedSender<Vec<u8>>,
    pub rx: UnboundedReceiver<Result<In, RecvErr>>,
    reader: tokio::task::AbortHandle,
}

impl<In> Drop for Conn<In> {
    fn drop(&mut self) {
        // a silent peer must not keep the pipe open
        self.reader.abort();
    }
}

/// Split a connected pipe into reader and writer tasks (needs a tokio runtime).
pub fn spawn_conn<S, In>(stream: S) -> Conn<In>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
    In: DeserializeOwned + Send + 'static,
{
    let (mut rd, mut wr) = tokio::io::split(stream);
    let (out_tx, mut out_rx) = unbounded_channel::<Vec<u8>>();
    let (in_tx, in_rx) = unbounded_channel();
    tokio::spawn(async move {
        while let Some(b) = out_rx.recv().await {
            if wr.write_all(&b).await.is_err() || wr.flush().await.is_err() {
                break;
            }
        }
        let _ = wr.shutdown().await;
    });
    let reader = tokio::spawn(async move {
        loop {
            match read_msg::<_, In>(&mut rd).await {
                Ok(v) => {
                    if in_tx.send(Ok(v)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = in_tx.send(Err(e));
                    break;
                }
            }
        }
    });
    Conn {
        tx: out_tx,
        rx: in_rx,
        reader: reader.abort_handle(),
    }
}

// ===================================================================== pipe

/// `\\.\pipe\<App>.<user>.<folder>`: one per Windows user and data folder.
pub fn pipe_name(data_dir: &Path) -> String {
    let user = current_user_sid().unwrap_or_default();
    format!(
        r"\\.\pipe\{}.{}.{}",
        crate::brand::APP_NAME,
        crate::sys::short_hash(&user),
        crate::sys::dir_key(data_dir)
    )
}

/// SID of the user running this process ("S-1-5-21-...").
pub fn current_user_sid() -> Option<String> {
    use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).ok()?;
        let mut len = 0u32;
        let _ = GetTokenInformation(tok, TokenUser, None, 0, &mut len);
        // u64 buffer: TOKEN_USER holds pointers and needs their alignment
        let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
        let res = GetTokenInformation(tok, TokenUser, Some(buf.as_mut_ptr() as *mut _), len, &mut len);
        let _ = CloseHandle(tok);
        res.ok()?;
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = windows::core::PWSTR::null();
        ConvertSidToStringSidW(tu.User.Sid, &mut s).ok()?;
        let out = s.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(s.0 as *mut _)));
        out
    }
}

/// A new pipe instance whose DACL only lets the current user in.
/// `first`: fail if the name already exists (someone else holds it).
pub fn create_server(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    let sid = current_user_sid().ok_or_else(|| io::Error::other("no user SID"))?;
    // protected DACL, one entry: full access for this user; nobody else
    let sddl = HSTRING::from(format!("D:P(A;;GA;;;{sid})"));
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&sddl, SDDL_REVISION_1, &mut sd, None).map_err(|e| io::Error::other(e.to_string()))?;
        let mut sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let res = ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(name, &mut sa as *mut _ as *mut _);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        res
    }
}

/// Accepts UI connections one after another; a fresh instance is always waiting.
pub struct Listener {
    name: String,
    next: NamedPipeServer,
}

impl Listener {
    /// Fails if the pipe exists already (another service, or a squatter).
    pub fn bind(name: &str) -> io::Result<Self> {
        Ok(Self {
            name: name.to_string(),
            next: create_server(name, true)?,
        })
    }

    pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
        self.next.connect().await?;
        let fresh = create_server(&self.name, false)?;
        Ok(std::mem::replace(&mut self.next, fresh))
    }
}

/// Connect to the service's pipe, retrying while it is busy or not there yet.
pub async fn connect(name: &str, timeout: Duration) -> io::Result<NamedPipeClient> {
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_PIPE_BUSY: i32 = 231;
    let start = Instant::now();
    loop {
        match ClientOptions::new().open(name) {
            Ok(c) => return Ok(c),
            Err(e) if matches!(e.raw_os_error(), Some(ERROR_PIPE_BUSY) | Some(ERROR_FILE_NOT_FOUND)) && start.elapsed() < timeout => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

/// PID of the process that created the pipe (the UI checks it is its service).
pub fn server_pid(c: &NamedPipeClient) -> Option<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
    let mut pid = 0u32;
    unsafe { GetNamedPipeServerProcessId(HANDLE(c.as_raw_handle()), &mut pid).ok()? };
    Some(pid)
}

/// PID of the connected client.
pub fn client_pid(s: &NamedPipeServer) -> Option<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Pipes::GetNamedPipeClientProcessId;
    let mut pid = 0u32;
    unsafe { GetNamedPipeClientProcessId(HANDLE(s.as_raw_handle()), &mut pid).ok()? };
    Some(pid)
}
