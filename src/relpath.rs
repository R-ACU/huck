//! Relative paths inside a sent folder ("Fotos/2024/IMG_001.jpg").
//!
//! On the wire every path is relative, uses `/` and starts with the name of the
//! sent folder. The receiver trusts nothing: [`check`] rejects anything that
//! could leave the quarantine or the download folder or that Windows treats
//! specially (absolute paths, drive letters, UNC, `..`, alternate data streams,
//! reserved device names, trailing dots and spaces, over-long names).

/// Longest relative path (UTF-16 units, folder name included). Together with a
/// usual download folder the full path stays near the classic Windows limit,
/// so Explorer and most programs can still open every received file.
pub const MAX_REL: usize = 240;
/// Longest single name (NTFS limit).
pub const MAX_NAME: usize = 255;
/// Deepest nesting accepted.
pub const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelErr {
    Empty,
    Absolute,
    Backslash,
    DotSegment,
    BadChar(char),
    Reserved(String),
    TrailingDotOrSpace,
    NameTooLong,
    TooLong,
    TooDeep,
}

impl std::fmt::Display for RelErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RelErr::Empty => write!(f, "empty name"),
            RelErr::Absolute => write!(f, "absolute path"),
            RelErr::Backslash => write!(f, "backslash in path"),
            RelErr::DotSegment => write!(f, "'.' or '..' in path"),
            RelErr::BadChar(c) => write!(f, "character {c:?} not allowed"),
            RelErr::Reserved(n) => write!(f, "reserved name {n}"),
            RelErr::TrailingDotOrSpace => write!(f, "name ends with a dot or space"),
            RelErr::NameTooLong => write!(f, "name longer than {MAX_NAME} characters"),
            RelErr::TooLong => write!(f, "path longer than {MAX_REL} characters"),
            RelErr::TooDeep => write!(f, "more than {MAX_DEPTH} levels"),
        }
    }
}

/// Windows device names, also with an extension ("nul.txt") and the
/// superscript digit forms Windows treats the same way.
fn reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$") {
        return true;
    }
    for p in ["COM", "LPT"] {
        if let Some(rest) = stem.strip_prefix(p) {
            let mut cs = rest.chars();
            if let (Some(c), None) = (cs.next(), cs.next()) {
                if c.is_ascii_digit() || matches!(c, '¹' | '²' | '³') {
                    return true;
                }
            }
        }
    }
    false
}

/// Check one name (a single path component).
pub fn check_name(name: &str) -> Result<(), RelErr> {
    if name.is_empty() {
        return Err(RelErr::Empty);
    }
    if name == "." || name == ".." {
        return Err(RelErr::DotSegment);
    }
    for c in name.chars() {
        match c {
            '\\' => return Err(RelErr::Backslash),
            '/' => return Err(RelErr::BadChar(c)),
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => return Err(RelErr::BadChar(c)),
            c if (c as u32) < 0x20 || c == '\u{7f}' => return Err(RelErr::BadChar(c)),
            _ => {}
        }
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(RelErr::TrailingDotOrSpace);
    }
    if name.encode_utf16().count() > MAX_NAME {
        return Err(RelErr::NameTooLong);
    }
    if reserved(name) {
        return Err(RelErr::Reserved(name.to_string()));
    }
    Ok(())
}

/// Check a relative path and return its components.
pub fn check(rel: &str) -> Result<Vec<&str>, RelErr> {
    if rel.is_empty() {
        return Err(RelErr::Empty);
    }
    if rel.starts_with('/') || rel.starts_with('\\') {
        return Err(RelErr::Absolute);
    }
    if rel.as_bytes().get(1) == Some(&b':') {
        // "C:..." (drive letter, drive-relative)
        return Err(RelErr::Absolute);
    }
    if rel.contains('\\') {
        return Err(RelErr::Backslash);
    }
    if rel.encode_utf16().count() > MAX_REL {
        return Err(RelErr::TooLong);
    }
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.len() > MAX_DEPTH {
        return Err(RelErr::TooDeep);
    }
    for p in &parts {
        check_name(p)?;
    }
    Ok(parts)
}

/// Case-insensitive key (Windows file names): two entries with the same key
/// would land on the same file.
pub fn key(rel: &str) -> String {
    rel.to_lowercase()
}

/// Join a checked relative path onto `base`.
pub fn join(base: &std::path::Path, rel: &str) -> std::path::PathBuf {
    let mut p = base.to_path_buf();
    for c in rel.split('/') {
        p.push(c);
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_normal_paths() {
        for ok in [
            "Fotos",
            "Fotos/2024/IMG_001.jpg",
            "Übung Ä/ö ü ß/Größe.txt",
            "a/.hidden",
            "a/b c/d.e.f",
        ] {
            assert!(check(ok).is_ok(), "{ok}");
        }
        assert_eq!(check("Fotos/a/b.txt").unwrap(), vec!["Fotos", "a", "b.txt"]);
    }

    #[test]
    fn rejects_every_evil_path() {
        let evil: &[(&str, RelErr)] = &[
            ("", RelErr::Empty),
            ("/etc/passwd", RelErr::Absolute),
            ("\\Windows\\System32", RelErr::Absolute),
            ("//server/share/x", RelErr::Absolute),
            ("\\\\server\\share\\x", RelErr::Absolute),
            ("\\\\?\\C:\\x", RelErr::Absolute),
            ("C:\\Windows", RelErr::Absolute),
            ("C:/Windows", RelErr::Absolute),
            ("C:x", RelErr::Absolute),
            ("..", RelErr::DotSegment),
            ("../x", RelErr::DotSegment),
            ("a/../../x", RelErr::DotSegment),
            ("a/./b", RelErr::DotSegment),
            ("a\\..\\b", RelErr::Backslash),
            ("a//b", RelErr::Empty),
            ("a/", RelErr::Empty),
            ("a/b.txt:evil", RelErr::BadChar(':')),
            ("a/b.txt::$DATA", RelErr::BadChar(':')),
            ("a/x<y", RelErr::BadChar('<')),
            ("a/x>y", RelErr::BadChar('>')),
            ("a/x\"y", RelErr::BadChar('"')),
            ("a/x|y", RelErr::BadChar('|')),
            ("a/x?y", RelErr::BadChar('?')),
            ("a/x*y", RelErr::BadChar('*')),
            ("a/x\u{0}y", RelErr::BadChar('\u{0}')),
            ("a/x\ny", RelErr::BadChar('\n')),
            ("a/CON", RelErr::Reserved("CON".into())),
            ("a/con.txt", RelErr::Reserved("con.txt".into())),
            ("NUL", RelErr::Reserved("NUL".into())),
            ("a/aux.tar.gz", RelErr::Reserved("aux.tar.gz".into())),
            ("a/prn", RelErr::Reserved("prn".into())),
            ("a/COM1", RelErr::Reserved("COM1".into())),
            ("a/lpt9.log", RelErr::Reserved("lpt9.log".into())),
            ("a/COM0", RelErr::Reserved("COM0".into())),
            ("a/COM¹", RelErr::Reserved("COM¹".into())),
            ("a/CONIN$", RelErr::Reserved("CONIN$".into())),
            ("a/nul .txt", RelErr::Reserved("nul .txt".into())),
            ("a/trailing.", RelErr::TrailingDotOrSpace),
            ("a/trailing ", RelErr::TrailingDotOrSpace),
            ("a/...", RelErr::TrailingDotOrSpace),
        ];
        for (p, want) in evil {
            assert_eq!(check(p).err().as_ref(), Some(want), "{p:?}");
        }
        // lengths and depth
        assert_eq!(check(&format!("a/{}", "x".repeat(256))).err(), Some(RelErr::TooLong));
        assert_eq!(check_name(&"x".repeat(256)).err(), Some(RelErr::NameTooLong));
        assert_eq!(check("a/".repeat(80).trim_end_matches('/')).err(), Some(RelErr::TooDeep));
        assert_eq!(check(&format!("a/{}", "x".repeat(238))).err(), None);
        assert_eq!(check(&format!("a/{}", "x".repeat(239))).err(), Some(RelErr::TooLong));
        // names that merely look close are fine
        for ok in ["a/CONSOLE.txt", "a/COM10", "a/LPT", "a/nul_x", "a/x.con"] {
            assert!(check(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn keys_are_case_insensitive() {
        assert_eq!(key("Fotos/A.JPG"), key("fotos/a.jpg"));
    }
}
