//! Release signing tool (never shipped to users).
//!
//!   huck-sign keygen                      create the key pair once (refuses to overwrite)
//!   huck-sign pubkey                      print the public key for brand.rs
//!   huck-sign sign <exe> <version>        write <exe>.sig
//!   huck-sign verify <exe> <version>      check <exe>.sig against brand.rs
//!
//! The private key lives in `%USERPROFILE%\.toss-signing\update-key.hex`,
//! outside the project folder (which is mirrored to a server). Override the
//! folder with `HUCK_SIGNING_DIR` (tests only). Losing the key means installed
//! apps never accept an update again.

use rand::RngCore;
use std::path::PathBuf;
use std::process::ExitCode;
use huck::update::{self, Version};

const KEY_FILE: &str = "update-key.hex";

fn key_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("HUCK_SIGNING_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".toss-signing")
}

fn load_secret() -> Result<[u8; 32], String> {
    let p = key_dir().join(KEY_FILE);
    let s = std::fs::read_to_string(&p).map_err(|e| format!("cannot read {}: {e} (run `huck-sign keygen` once)", p.display()))?;
    update::parse_hex32(&s).ok_or_else(|| format!("{} is not a 64-character hex key", p.display()))
}

fn sig_path(exe: &str) -> PathBuf {
    PathBuf::from(format!("{exe}.sig"))
}

fn run(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("keygen") => {
            let dir = key_dir();
            let p = dir.join(KEY_FILE);
            if p.exists() {
                return Err(format!("{} already exists; refusing to overwrite the signing key", p.display()));
            }
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let mut secret = [0u8; 32];
            rand::rng().fill_bytes(&mut secret);
            let hex = data_encoding::HEXLOWER.encode(&secret);
            {
                use std::io::Write;
                let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&p).map_err(|e| e.to_string())?;
                f.write_all(hex.as_bytes()).map_err(|e| e.to_string())?;
                f.sync_all().map_err(|e| e.to_string())?;
            }
            println!("private key written to {}", p.display());
            println!("public key (put into src/brand.rs UPDATE_PUBLIC_KEY):");
            println!("{}", update::public_hex(&secret));
            Ok(())
        }
        Some("pubkey") => {
            println!("{}", update::public_hex(&load_secret()?));
            Ok(())
        }
        Some("sign") => {
            let (Some(exe), Some(ver)) = (args.get(1), args.get(2)) else {
                return Err("usage: huck-sign sign <exe> <version>".into());
            };
            let v = Version::parse(ver).ok_or("version must look like 1.2.3")?;
            let secret = load_secret()?;
            let built_in = update::parse_hex32(huck::brand::UPDATE_PUBLIC_KEY).unwrap_or([0; 32]);
            if update::parse_hex32(&update::public_hex(&secret)) != Some(built_in) {
                return Err("this key does not match UPDATE_PUBLIC_KEY in brand.rs; installed apps would reject the update".into());
            }
            let bytes = std::fs::read(exe).map_err(|e| format!("{exe}: {e}"))?;
            let sig = update::sign(&secret, &v, &bytes);
            update::verify(&built_in, &v, &bytes, &sig).map_err(|_| "self-check of the new signature failed")?;
            std::fs::write(sig_path(exe), sig).map_err(|e| e.to_string())?;
            println!("signed {exe} as {v} -> {}", sig_path(exe).display());
            Ok(())
        }
        Some("verify") => {
            let (Some(exe), Some(ver)) = (args.get(1), args.get(2)) else {
                return Err("usage: huck-sign verify <exe> <version>".into());
            };
            let v = Version::parse(ver).ok_or("version must look like 1.2.3")?;
            let public = update::parse_hex32(huck::brand::UPDATE_PUBLIC_KEY).unwrap_or([0; 32]);
            let bytes = std::fs::read(exe).map_err(|e| format!("{exe}: {e}"))?;
            let sig = std::fs::read_to_string(sig_path(exe)).map_err(|e| format!("{}: {e}", sig_path(exe).display()))?;
            update::verify(&public, &v, &bytes, &sig).map_err(|_| "signature does NOT match".to_string())?;
            println!("signature ok ({v})");
            Ok(())
        }
        _ => Err("usage: huck-sign keygen | pubkey | sign <exe> <version> | verify <exe> <version>".into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("huck-sign: {e}");
            ExitCode::FAILURE
        }
    }
}
