//! Number, size, speed and time formatting for the UI.

use crate::i18n::{lang, Lang};

fn dec(v: f64, digits: usize) -> String {
    let s = format!("{v:.digits$}");
    if lang() == Lang::De {
        s.replace('.', ",")
    } else {
        s
    }
}

fn unit(bytes: u64) -> (f64, &'static str) {
    let b = bytes as f64;
    const K: f64 = 1024.0;
    if b >= K * K * K {
        (b / (K * K * K), "GB")
    } else if b >= K * K {
        (b / (K * K), "MB")
    } else if b >= K {
        (b / K, "KB")
    } else {
        (b, "B")
    }
}

fn num(v: f64, u: &str) -> String {
    if u == "B" {
        format!("{v:.0}")
    } else if v < 10.0 {
        dec(v, 1)
    } else {
        format!("{v:.0}")
    }
}

/// "4,8 MB", "212 MB", "1,8 GB".
pub fn size(bytes: u64) -> String {
    let (v, u) = unit(bytes);
    format!("{} {u}", num(v, u))
}

/// Progress pair in the unit of the total: "1,12 von 1,8 GB".
pub fn size_pair(done: u64, total: u64) -> (String, String) {
    let (tv, u) = unit(total);
    let div = tv / (total.max(1) as f64);
    let dv = done as f64 * div;
    let d = if u == "GB" { dec(dv, 2) } else { num(dv, u) };
    (d, format!("{} {u}", num(tv, u)))
}

/// "41 MB/s".
pub fn speed(bps: f64) -> String {
    format!("{}/s", size(bps.max(0.0) as u64))
}

/// "17 s", "3 min", "1 h 05 min".
pub fn duration(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min", s.div_ceil(60))
    } else {
        format!("{} h {:02} min", s / 3600, (s % 3600) / 60)
    }
}
