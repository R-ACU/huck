//! Secrets at rest: Windows DPAPI (`CryptProtectData`, current user only).
//!
//! Files written here start with [`MAGIC`] followed by the DPAPI blob, so a
//! plaintext file from an older version is easy to tell apart and migrate.
//! Used for the iroh identity (`identity.key`) and the VirusTotal key (`vt.key`).

use anyhow::{anyhow, bail, Result};
use std::path::Path;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

/// Header of every protected file. Frozen file format (from the former working
/// name Toss): keys copied over from `%APPDATA%\Toss` must stay readable.
pub const MAGIC: &[u8] = b"TOSS-DPAPI1\n";

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    }
}

/// Copy the output blob and free it with `LocalFree`.
unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
    let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
    v
}

/// Encrypt for the current Windows user. `purpose` is mixed in as entropy so
/// one protected value cannot be swapped in for another.
pub fn protect(data: &[u8], purpose: &str) -> Result<Vec<u8>> {
    let input = blob(data);
    let entropy = blob(purpose.as_bytes());
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            windows::core::w!("Huck"),
            Some(&entropy),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .map_err(|e| anyhow!("CryptProtectData: {e}"))?;
        Ok(take(out))
    }
}

pub fn unprotect(data: &[u8], purpose: &str) -> Result<Vec<u8>> {
    let input = blob(data);
    let entropy = blob(purpose.as_bytes());
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(&input, None, Some(&entropy), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            .map_err(|e| anyhow!("CryptUnprotectData: {e}"))?;
        Ok(take(out))
    }
}

/// What a secret file contains.
pub enum Stored {
    Missing,
    /// Written by an older version without encryption.
    Plain(Vec<u8>),
    Protected(Vec<u8>),
}

/// Read a secret file; decrypts protected files.
pub fn read(path: &Path, purpose: &str) -> Result<Stored> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Stored::Missing),
        Err(e) => return Err(e.into()),
    };
    match bytes.strip_prefix(MAGIC) {
        Some(rest) => Ok(Stored::Protected(unprotect(rest, purpose)?)),
        None => Ok(Stored::Plain(bytes)),
    }
}

/// Encrypt and write atomically (temp file, flush, rename over the target), then
/// read the new file back and decrypt it once: the caller only gets `Ok` when
/// the value can really be recovered. A failure leaves an existing file untouched.
pub fn write(path: &Path, data: &[u8], purpose: &str) -> Result<()> {
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&protect(data, purpose)?);
    let tmp = path.with_extension("tmp-secret");
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&out)?;
        f.sync_all()?;
    }
    // verify before it replaces anything
    let back = std::fs::read(&tmp)?;
    let ok = back
        .strip_prefix(MAGIC)
        .map(|b| unprotect(b, purpose))
        .transpose()?
        .is_some_and(|v| v == data);
    if !ok {
        let _ = std::fs::remove_file(&tmp);
        bail!("verification of {} failed", path.display());
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_purpose() {
        let p = protect(b"geheim", "a").unwrap();
        assert_ne!(&p[..], b"geheim");
        assert_eq!(unprotect(&p, "a").unwrap(), b"geheim");
        assert!(unprotect(&p, "b").is_err(), "wrong purpose must fail");
    }

    #[test]
    fn file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("huck-secret-{}", std::process::id()));
        let f = dir.join("x.key");
        assert!(matches!(read(&f, "x").unwrap(), Stored::Missing));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&f, [7u8; 32]).unwrap();
        assert!(matches!(read(&f, "x").unwrap(), Stored::Plain(v) if v == [7u8; 32]));
        write(&f, &[9u8; 32], "x").unwrap();
        let raw = std::fs::read(&f).unwrap();
        assert!(raw.starts_with(MAGIC) && !raw.windows(32).any(|w| w == [9u8; 32]));
        assert!(matches!(read(&f, "x").unwrap(), Stored::Protected(v) if v == [9u8; 32]));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
