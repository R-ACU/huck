//! Lucide icon font codepoints (lucide-static 1.87.0, `font/codepoints.json`).

pub const SEND: char = '\u{e152}';
pub const MINUS: char = '\u{e11c}';
pub const SQUARE: char = '\u{e167}';
pub const X: char = '\u{e1b2}';
pub const SEARCH: char = '\u{e151}';
pub const USER_PLUS: char = '\u{e1a2}';
pub const CHECK: char = '\u{e06c}';
pub const CHECK_CHECK: char = '\u{e38e}';
pub const COPY: char = '\u{e09e}';
pub const FOLDER: char = '\u{e0d7}';
pub const FOLDER_OPEN: char = '\u{e247}';
pub const MORE: char = '\u{e0b6}';
pub const UPLOAD: char = '\u{e19e}';
pub const FILE: char = '\u{e0c0}';
pub const FILE_ARCHIVE: char = '\u{e30d}';
pub const FILE_AUDIO: char = '\u{e31a}';
pub const FILE_VIDEO: char = '\u{e321}';
pub const IMAGE: char = '\u{e0f6}';
pub const FILE_TEXT: char = '\u{e0cc}';
pub const FILE_CODE: char = '\u{e0c3}';
pub const FILE_COG: char = '\u{e316}';
pub const PACKAGE: char = '\u{e129}';
pub const SETTINGS: char = '\u{e154}';
pub const REFRESH: char = '\u{e145}';
pub const EYE: char = '\u{e0ba}';
pub const EYE_OFF: char = '\u{e0bb}';
pub const BAN: char = '\u{e051}';
pub const USER_MINUS: char = '\u{e1a1}';
pub const CLIPBOARD_PASTE: char = '\u{e3e8}';
pub const ALERT: char = '\u{e077}';
pub const SHIELD: char = '\u{e158}';
pub const SHIELD_CHECK: char = '\u{e1ff}';
pub const SHIELD_QUESTION: char = '\u{e40e}';
pub const SHIELD_ALERT: char = '\u{e1fe}';
pub const SHIELD_OFF: char = '\u{e15a}';
pub const LOADER: char = '\u{e109}';
pub const SKIP_FORWARD: char = '\u{e160}';
pub const FILE_X: char = '\u{e0cd}';
pub const TRASH: char = '\u{e18e}';
pub const LOCK: char = '\u{e10b}';
pub const LOCK_OPEN: char = '\u{e10c}';
pub const EXTERNAL_LINK: char = '\u{e0b9}';
pub const ARROW_LEFT: char = '\u{e048}';
pub const USER: char = '\u{e19f}';
pub const KEY_ROUND: char = '\u{e4a3}';
pub const DOWNLOAD: char = '\u{e0b2}';
pub const INFO: char = '\u{e0f9}';
pub const ARROW_UP_CIRCLE: char = '\u{e07b}';
pub const ARROW_UP_DOWN: char = '\u{e37d}';

/// Icon for a file name by extension.
pub fn for_file(name: &str) -> char {
    let ext = std::path::Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "zst" => FILE_ARCHIVE,
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus" => FILE_AUDIO,
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "m4v" => FILE_VIDEO,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "heic" | "avif" | "tif" | "tiff" => IMAGE,
        "txt" | "md" | "pdf" | "doc" | "docx" | "odt" | "rtf" => FILE_TEXT,
        "rs" | "js" | "ts" | "py" | "json" | "html" | "css" | "c" | "cpp" | "h" | "go" | "java" => FILE_CODE,
        "exe" | "msi" | "bat" | "cmd" | "ps1" | "scr" | "dll" => FILE_COG,
        "jar" | "pak" | "iso" | "img" => PACKAGE,
        _ => FILE,
    }
}
