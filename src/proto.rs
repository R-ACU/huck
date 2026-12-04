//! Wire protocol on ALPN `huck/1`.
//!
//! Every request opens a fresh bidirectional QUIC stream and starts with one
//! length-prefixed JSON frame (u32 big endian + JSON). For offers the stream then
//! carries the raw file bytes, back to back, after the receiver said `Accept`.

use anyhow::{bail, Result};
use iroh::endpoint::{RecvStream, SendStream};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

pub const ALPN: &[u8] = b"huck/1";
/// One offer frame lists every file of a folder (path, size, SHA-256).
pub const MAX_FRAME: usize = 4 * 1024 * 1024;
/// Files plus folders in one offer.
pub const MAX_FILES: usize = 10_000;

/// QUIC error codes.
pub const CODE_REJECT: u32 = 0x10;
pub const CODE_CANCEL: u32 = 0x11;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfferFile {
    /// File name (for a file inside a folder: the last part of `path`).
    pub name: String,
    pub size: u64,
    pub sha256: String,
    /// Inside a sent folder: relative path with `/`, starting with the folder
    /// name ("Fotos/2024/a.jpg"). Checked with `relpath::check` on arrival.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Req {
    /// "I entered your code": token from the code plus my display name.
    FriendRequest { token: String, name: String },
    /// "I accepted you" (answer to an earlier request, or saving a new contact).
    FriendAccepted { name: String },
    /// Presence check between friends; carries the current display name.
    Ping { name: String },
    /// File offer. `token` is set when the sender is not (yet) a friend.
    Offer {
        name: String,
        token: Option<String>,
        files: Vec<OfferFile>,
        /// Every folder of the sent folders (relative, `/`, root included),
        /// so empty sub folders arrive too.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        dirs: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Resp {
    /// Request is shown to the user.
    RequestReceived { name: String },
    /// Both sides are friends now.
    Friends { name: String },
    Pong { name: String },
    Accept,
    Decline,
    /// Receiver verified (or failed to verify) everything.
    Done { ok: bool, reason: Option<String> },
}

pub async fn write_frame<T: Serialize>(s: &mut SendStream, v: &T) -> Result<()> {
    let b = serde_json::to_vec(v)?;
    if b.len() > MAX_FRAME {
        bail!("frame too large");
    }
    let mut buf = Vec::with_capacity(4 + b.len());
    buf.extend_from_slice(&(b.len() as u32).to_be_bytes());
    buf.extend_from_slice(&b);
    s.write_all(&buf).await?;
    Ok(())
}

pub async fn read_frame<T: DeserializeOwned>(r: &mut RecvStream) -> Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let n = u32::from_be_bytes(len) as usize;
    if n > MAX_FRAME {
        bail!("frame too large");
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}
