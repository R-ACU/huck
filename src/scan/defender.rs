//! Windows Defender command-line scan of one file in quarantine:
//! `MpCmdRun.exe -Scan -ScanType 3 -File <path> -DisableRemediation`, started
//! without a console window. Exit code 0 means nothing found, 2 means a threat
//! *or* a failed scan, so the output decides. A missing or disabled Defender
//! (another antivirus is active) is reported as unavailable, not as an error.

use super::DefenderVerdict;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Upper bound for one file (very large archives take a while).
const MAX_SCAN: Duration = Duration::from_secs(20 * 60);

/// Platform folder names look like `4.18.26100.4-0`.
fn version_key(name: &str) -> Vec<u64> {
    name.split(['.', '-']).map(|p| p.parse::<u64>().unwrap_or(0)).collect()
}

/// `MpCmdRun.exe` of the newest Defender platform, else the one in Program Files.
pub fn find() -> Option<PathBuf> {
    if let Some(pd) = std::env::var_os("ProgramData") {
        let platform = PathBuf::from(pd).join("Microsoft").join("Windows Defender").join("Platform");
        if let Ok(rd) = std::fs::read_dir(&platform) {
            let mut dirs: Vec<(Vec<u64>, PathBuf)> = rd
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .map(|e| (version_key(&e.file_name().to_string_lossy()), e.path()))
                .collect();
            dirs.sort();
            for (_, d) in dirs.into_iter().rev() {
                let exe = d.join("MpCmdRun.exe");
                if exe.is_file() {
                    return Some(exe);
                }
            }
        }
    }
    let pf = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let exe = pf.join("Windows Defender").join("MpCmdRun.exe");
    exe.is_file().then_some(exe)
}

/// MpCmdRun writes OEM text; some builds write UTF-16.
fn decode(bytes: &[u8]) -> String {
    let nuls = bytes.iter().filter(|b| **b == 0).count();
    if bytes.len() > 4 && nuls * 3 > bytes.len() {
        let wide: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&wide)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// Threat names from the report, independent of the display language:
/// values after a colon that look like `Type:Platform/Family`.
pub fn threat_names(out: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for line in out.lines() {
        let Some((_, val)) = line.split_once(" : ").or_else(|| line.split_once(": ")) else { continue };
        let val = val.trim();
        let Some((kind, rest)) = val.split_once(':') else { continue };
        let looks = !kind.is_empty()
            && kind.chars().all(|c| c.is_ascii_alphanumeric())
            && rest.contains('/')
            && !rest.contains('\\')
            && !val.contains(' ');
        if looks && !v.iter().any(|x| x == val) {
            v.push(val.to_string());
        }
    }
    v
}

/// Interpret exit code and output.
pub fn interpret(code: Option<i32>, out: &str) -> DefenderVerdict {
    let names = threat_names(out);
    match code {
        Some(0) if names.is_empty() => DefenderVerdict::Clean,
        _ if !names.is_empty() => DefenderVerdict::Threat { name: names.join(", ") },
        Some(c) => {
            // "CmdTool: Failed with hr = 0x80070002" and friends: no verdict
            let hr = out
                .split("0x")
                .nth(1)
                .map(|h| format!("0x{}", h.chars().take_while(|c| c.is_ascii_hexdigit()).collect::<String>()))
                .unwrap_or_else(|| format!("exit {c}"));
            DefenderVerdict::Unavailable { why: hr }
        }
        None => DefenderVerdict::Unavailable { why: "killed".into() },
    }
}

/// Files of the report that lie inside `root` (the scanned folder), any
/// display language: values after a colon that start with the root path.
/// Archive members ("a.zip->x.exe") count as the archive.
pub fn threat_paths(out: &str, root: &Path) -> Vec<PathBuf> {
    let base = root.to_string_lossy().to_lowercase();
    let mut v: Vec<PathBuf> = Vec::new();
    for line in out.lines() {
        let Some((_, val)) = line.split_once(" : ").or_else(|| line.split_once(": ")) else { continue };
        let val = val.trim();
        let val = val.split("->").next().unwrap_or(val).trim();
        if val.to_lowercase().starts_with(&base) {
            let p = PathBuf::from(val);
            if !v.contains(&p) {
                v.push(p);
            }
        }
    }
    v
}

/// Scan one file. Returns `None` when `cancel` fired (user skipped).
pub async fn scan(exe: &Path, file: &Path, cancel: &CancellationToken) -> Option<DefenderVerdict> {
    scan_report(exe, file, cancel).await.map(|(v, _)| v)
}

/// Scan a file or a whole folder; also returns the flagged files the report
/// names (empty when it names none). `None` when `cancel` fired.
pub async fn scan_report(exe: &Path, file: &Path, cancel: &CancellationToken) -> Option<(DefenderVerdict, Vec<PathBuf>)> {
    if !file.exists() {
        // real-time protection already took it away
        return Some((DefenderVerdict::Removed, Vec::new()));
    }
    let mut cmd = tokio::process::Command::new(exe);
    cmd.arg("-Scan")
        .arg("-ScanType")
        .arg("3")
        .arg("-File")
        .arg(file)
        .arg("-DisableRemediation")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .creation_flags(CREATE_NO_WINDOW);
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Some((DefenderVerdict::Unavailable { why: e.to_string() }, Vec::new())),
    };
    // dropping the future (skip, timeout) drops the child, which kills it
    let (code, out) = tokio::select! {
        r = child.wait_with_output() => match r {
            Ok(o) => {
                let mut out = o.stdout;
                out.extend_from_slice(&o.stderr);
                (o.status.code(), out)
            }
            Err(e) => return Some((DefenderVerdict::Unavailable { why: e.to_string() }, Vec::new())),
        },
        _ = cancel.cancelled() => return None,
        _ = tokio::time::sleep(MAX_SCAN) => return Some((DefenderVerdict::Unavailable { why: "timeout".into() }, Vec::new())),
    };
    let text = decode(&out);
    let v = interpret(code, &text);
    if matches!(v, DefenderVerdict::Unavailable { .. }) && !file.exists() {
        return Some((DefenderVerdict::Removed, Vec::new()));
    }
    let paths = if matches!(v, DefenderVerdict::Threat { .. }) { threat_paths(&text, file) } else { Vec::new() };
    Some((v, paths))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUND: &str = "Scan starting...\r\nScan finished.\r\nScanning C:\\q\\0.part found 1 threats.\r\n\r\n<===LIST OF DETECTED THREATS===>\r\n----- Threat information -----\r\nThreat                  : Virus:DOS/EICAR_Test_File\r\nResources               : 1 total\r\n    file                : C:\\q\\0.part\r\n-----\r\n";

    #[test]
    fn parses_reports() {
        assert_eq!(threat_names(FOUND), vec!["Virus:DOS/EICAR_Test_File".to_string()]);
        assert_eq!(interpret(Some(2), FOUND), DefenderVerdict::Threat { name: "Virus:DOS/EICAR_Test_File".into() });
        let clean = "Scan starting...\r\nScan finished.\r\nScanning C:\\q\\0.part found no threats.\r\n";
        assert_eq!(interpret(Some(0), clean), DefenderVerdict::Clean);
        let failed = "CmdTool: Failed with hr = 0x80070002. Check C:\\Temp\\MpCmdRun.log for more information";
        assert_eq!(interpret(Some(2), failed), DefenderVerdict::Unavailable { why: "0x80070002".into() });
        // German labels, same structure
        let de = "Bedrohung               : Trojan:Win32/Wacatac.B!ml\r\n    Datei               : C:\\x\\y.exe\r\n";
        assert_eq!(threat_names(de), vec!["Trojan:Win32/Wacatac.B!ml".to_string()]);
        // folder scan: the flagged file inside the scanned folder, any language
        let folder = "Threat : Virus:DOS/EICAR_Test_File\r\n    file : C:\\q\\d0\\Fotos\\sub\\x.com\r\n    Datei : C:\\q\\d0\\Fotos\\a.zip->inner.exe\r\n    file : C:\\elsewhere\\y.exe\r\n";
        assert_eq!(
            threat_paths(folder, Path::new(r"C:\q\d0\Fotos")),
            vec![PathBuf::from(r"C:\q\d0\Fotos\sub\x.com"), PathBuf::from(r"C:\q\d0\Fotos\a.zip")]
        );
    }

    #[test]
    fn versions_sort() {
        assert!(version_key("4.18.26100.4-0") > version_key("4.18.26090.9-0"));
    }
}
