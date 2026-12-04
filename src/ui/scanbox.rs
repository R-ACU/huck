//! Virus scan results as the small tinted box from the mockup (`.scan`):
//! clean (blue, the check color), unknown (amber), threat (red), running or
//! skipped (neutral). An optional second line, below a thin rule, says what
//! happens after accepting (Defender in quarantine).
//! The texts are built here from the per-file verdicts; notification and
//! history call [`offer`], [`running`] and [`result`] and paint with [`show`].

use super::icons;
use super::theme::{font, th, W};
use super::w;
use egui::text::LayoutJob;
use egui::{Color32, Galley, Pos2, Rect, Sense, Stroke, StrokeKind, TextFormat, Ui, Vec2};
use std::sync::Arc;
use huck::i18n::{fill, t};
use huck::model::{ContactKind, Model, Transfer};
use huck::scan::{is_program, DefenderVerdict, Fate, ScanResult, Step, VtVerdict};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Ok,
    Warn,
    Bad,
    /// Running, skipped, neutral.
    Run,
}

#[derive(Clone, Debug)]
pub struct Summary {
    pub tone: Tone,
    pub icon: char,
    pub bold: String,
    pub rest: String,
    pub sub: String,
    /// Rotate the icon (work in progress).
    pub spin: bool,
    /// Second line in the check color: what happens after accepting.
    pub after: Option<String>,
}

impl Summary {
    fn new(tone: Tone, icon: char) -> Self {
        Self {
            tone,
            icon,
            bold: String::new(),
            rest: String::new(),
            sub: String::new(),
            spin: false,
            after: None,
        }
    }
    fn bold(mut self, s: impl Into<String>) -> Self {
        self.bold = s.into();
        self
    }
    fn rest(mut self, s: impl Into<String>) -> Self {
        self.rest = s.into();
        self
    }
    fn sub(mut self, s: impl Into<String>) -> Self {
        self.sub = s.into();
        self
    }
    fn after(mut self, s: Option<&str>) -> Self {
        self.after = s.filter(|s| !s.is_empty()).map(str::to_string);
        self
    }
}

/// Sender is a saved friend.
fn friend(m: &Model, tr: &Transfer) -> bool {
    m.contact(&tr.peer).is_some_and(|c| c.kind == ContactKind::Friend)
}

/// VirusTotal reported a threat for one of the offered files.
pub fn vt_threat(tr: &Transfer) -> bool {
    tr.files.iter().any(|f| f.vt.as_ref().is_some_and(|v| v.is_threat()))
}

/// Programs from someone who is not a saved friend and that VirusTotal has
/// not confirmed as clean: "Decline" becomes the main button.
pub fn decline_first(m: &Model, tr: &Transfer) -> bool {
    !friend(m, tr)
        && tr
            .files
            .iter()
            .any(|f| is_program(&f.name) && !f.vt.as_ref().is_some_and(|v| v.is_clean()))
}

/// Before accepting: what VirusTotal said about the announced hashes.
pub fn offer(m: &Model, tr: &Transfer) -> Option<Summary> {
    if !tr.scan_on {
        return None;
    }
    let tx = t();
    let vts: Vec<(&str, &VtVerdict)> = tr.files.iter().filter_map(|f| f.vt.as_ref().map(|v| (f.name.as_str(), v))).collect();
    let any = |p: &dyn Fn(&VtVerdict) -> bool| vts.iter().any(|(_, v)| p(v));
    let multi = tr.files.len() > 1;
    let after = if m.settings.defender { tx.after_sub } else { "" };
    let name = m.name_of(&tr.peer);

    if let Some((file, VtVerdict::Threat { positives, total, name })) = vts.iter().find(|(_, v)| v.is_threat()) {
        let sub = if multi { fill(tx.vt_threat_in, &[("name", name), ("file", file)]) } else { name.clone() };
        return Some(
            Summary::new(Tone::Bad, icons::SHIELD_ALERT)
                .bold(fill(tx.vt_of, &[("a", &positives.to_string()), ("b", &total.to_string())]))
                .rest(tx.vt_flag_rest)
                .sub(sub),
        );
    }
    if any(&|v| *v == VtVerdict::Pending) {
        let mut s = Summary::new(Tone::Run, icons::LOADER).rest(tx.vt_pending);
        s.spin = true;
        return Some(s);
    }
    let unknown = vts.iter().filter(|(_, v)| **v == VtVerdict::Unknown).count();
    if unknown > 0 {
        let prog_new = !friend(m, tr) && tr.files.iter().any(|f| is_program(&f.name) && f.vt == Some(VtVerdict::Unknown));
        let bold = if multi { fill(tx.vt_unknown_n, &[("n", &unknown.to_string())]) } else { tx.vt_unknown.to_string() };
        let sub = if prog_new { fill(tx.unknown_prog_sub, &[("name", &name)]) } else { tx.unknown_sub.to_string() };
        return Some(
            Summary::new(Tone::Warn, icons::SHIELD_QUESTION)
                .bold(bold)
                .sub(sub)
                .after(m.settings.defender.then_some(tx.after_line)),
        );
    }
    let clean: Vec<&VtVerdict> = vts.iter().map(|(_, v)| *v).filter(|v| v.is_clean()).collect();
    if !clean.is_empty() && clean.len() == vts.iter().filter(|(_, v)| **v != VtVerdict::NotChecked).count() {
        if clean.len() == 1 && !multi {
            if let VtVerdict::Clean { total, since, .. } = clean[0] {
                let sub = match since {
                    Some(y) => fill(tx.vt_since, &[("y", &y.to_string())]),
                    None => tx.vt_known.to_string(),
                };
                return Some(
                    Summary::new(Tone::Ok, icons::SHIELD_CHECK)
                        .bold(fill(tx.vt_of, &[("a", "0"), ("b", &total.to_string())]))
                        .rest(tx.vt_flag_rest)
                        .sub(sub),
                );
            }
        }
        return Some(
            Summary::new(Tone::Ok, icons::SHIELD_CHECK)
                .bold(tx.vt_nothing)
                .sub(fill(tx.vt_multi_sub, &[("a", &clean.len().to_string()), ("b", &tr.files.len().to_string())])),
        );
    }
    let warn = |bold: &str, sub: &str| Some(Summary::new(Tone::Warn, icons::SHIELD_QUESTION).bold(bold).sub(sub));
    if any(&|v| *v == VtVerdict::Busy) {
        return warn(tx.vt_busy, after);
    }
    if any(&|v| *v == VtVerdict::DailyLimit) {
        return warn(tx.vt_limit, after);
    }
    if any(&|v| *v == VtVerdict::BadKey) {
        return warn(tx.vt_badkey, if m.settings.defender { tx.after_badkey_sub } else { "" });
    }
    if any(&|v| *v == VtVerdict::Offline) {
        return warn(tx.vt_offline, after);
    }
    // no key (or nothing looked up): Defender alone
    if m.settings.defender {
        Some(Summary::new(Tone::Run, icons::SHIELD).rest(tx.defender_later))
    } else {
        warn(tx.no_check, tx.no_check_sub)
    }
}

/// While the downloaded files are checked.
pub fn running(tr: &Transfer) -> Summary {
    let tx = t();
    let (label, n) = match tr.phase {
        Some(p) => {
            let l = match p.step {
                Step::Lookup => tx.run_lookup,
                Step::Defender => tx.run_defender,
                Step::Upload => tx.run_upload,
                Step::Analysis => tx.run_analysis,
            };
            let n = if p.count > 1 && p.step != Step::Lookup {
                fill(tx.run_n, &[("a", &(p.index + 1).to_string()), ("b", &p.count.to_string())])
            } else {
                String::new()
            };
            (l, n)
        }
        None => (tx.run_defender, String::new()),
    };
    let mut s = Summary::new(Tone::Run, icons::LOADER).rest(format!("{label}{n}")).sub(tx.run_sub);
    s.spin = true;
    s
}

fn by_label(by: &str) -> &'static str {
    if by == "virustotal" {
        "VirusTotal"
    } else {
        "Windows Defender"
    }
}

/// After the download: the final verdict. `compact` is the one-line history form.
pub fn result(tr: &Transfer, compact: bool) -> Option<Summary> {
    let tx = t();
    if !tr.scan_on || tr.files.iter().all(|f| matches!(f.scan, None | Some(ScanResult::Skipped))) {
        return None;
    }
    // threats first
    let threats: Vec<_> = tr.files.iter().filter(|f| f.scan.as_ref().is_some_and(|s| s.is_threat())).collect();
    if let Some(f) = threats.first() {
        if threats.iter().all(|f| f.fate == Some(Fate::Deleted)) {
            return Some(Summary::new(Tone::Run, icons::TRASH).rest(tx.res_deleted));
        }
        if threats.iter().all(|f| f.fate == Some(Fate::Released)) {
            return Some(Summary::new(Tone::Warn, icons::LOCK_OPEN).rest(tx.res_released));
        }
        if f.fate == Some(Fate::Blocked) {
            return Some(Summary::new(Tone::Bad, icons::SHIELD_ALERT).rest(tx.res_release_blocked));
        }
        let gone = f.fate == Some(Fate::Gone) || f.defender == Some(DefenderVerdict::Removed);
        let Some(ScanResult::Threat { by, name }) = &f.scan else { return None };
        if gone || name.is_empty() {
            let label = if gone { tx.res_removed } else { tx.res_blocked };
            let s = Summary::new(Tone::Bad, icons::SHIELD_ALERT).bold(label);
            return Some(if compact { s } else { s.sub(tx.res_threat_sub) });
        }
        return Some(if compact {
            Summary::new(Tone::Bad, icons::SHIELD_ALERT).bold(name.clone()).rest(format!(" · {}", tx.quarantined))
        } else {
            Summary::new(Tone::Bad, icons::SHIELD_ALERT)
                .bold(fill(tx.res_threat, &[("by", by_label(by)), ("name", name)]))
                .sub(tx.res_threat_sub)
        });
    }
    if tr.files.iter().any(|f| f.scan == Some(ScanResult::UserSkipped)) {
        return Some(Summary::new(Tone::Run, icons::SHIELD_OFF).rest(tx.res_skipped));
    }
    let f = tr.files.iter().find(|f| f.scan.is_some())?;
    let mut parts: Vec<String> = Vec::new();
    if let Some(VtVerdict::Clean { total, .. }) = &f.vt {
        parts.push(fill(tx.res_vt_clean, &[("a", "0"), ("b", &total.to_string())]));
    }
    match &f.defender {
        Some(DefenderVerdict::Clean) => parts.push(tx.res_def_clean.to_string()),
        Some(DefenderVerdict::Unavailable { .. }) => parts.push(tx.res_def_missing.to_string()),
        Some(DefenderVerdict::Off) => parts.push(tx.res_def_off.to_string()),
        _ => {}
    }
    if f.vt == Some(VtVerdict::Unknown) {
        parts.push(tx.res_vt_unknown.to_string());
    }
    let unchecked = tr.files.iter().any(|f| f.scan == Some(ScanResult::Unchecked));
    if unchecked {
        let mut p = vec![tx.res_unchecked.to_string()];
        p.extend(parts.into_iter().filter(|s| !s.starts_with("VirusTotal ")));
        return Some(Summary::new(Tone::Warn, icons::SHIELD_QUESTION).rest(p.join(" · ")));
    }
    Some(Summary::new(Tone::Ok, icons::SHIELD_CHECK).rest(parts.join(" · ")))
}

// ------------------------------------------------------------------ paint

const PAD_X: f32 = 12.0;
const PAD_Y: f32 = 11.0;
const ICON: f32 = 16.0;
const GAP: f32 = 10.0;
/// Space above and below the rule before the `after` line.
const RULE: f32 = 9.0;

/// background, icon, text, rule between the lines
fn colors(tone: Tone) -> (Color32, Color32, Color32, Color32) {
    let th = th();
    match tone {
        Tone::Ok => (th.safe_bg, th.safe, th.text, th.safe_line),
        Tone::Warn => (th.warn_bg, th.warn, th.text, th.warn_line),
        Tone::Bad => (th.bad_bg, th.bad, th.text, th.bad_line),
        Tone::Run => (th.bg, th.muted, th.muted, th.line),
    }
}

struct Lay {
    main: Arc<Galley>,
    /// Font size of the main line.
    size: f32,
    sub: Option<Arc<Galley>>,
    after: Option<Arc<Galley>>,
}

fn layout(ui: &Ui, s: &Summary, text_w: f32) -> Lay {
    let th = th();
    let (_, _, col, _) = colors(s.tone);
    let w = text_w.max(40.0);
    let mut job = LayoutJob::default();
    if !s.bold.is_empty() {
        job.append(&s.bold, 0.0, TextFormat::simple(font(th.fs_ui + 0.5, W::Semibold), col));
    }
    if !s.rest.is_empty() {
        let size = if s.bold.is_empty() { th.fs_ui } else { th.fs_ui + 0.5 };
        job.append(&s.rest, 0.0, TextFormat::simple(font(size, W::Regular), col));
    }
    job.wrap.max_width = w;
    let main = ui.painter().layout_job(job);
    let size = if s.bold.is_empty() { th.fs_ui } else { th.fs_ui + 0.5 };
    let small = |text: &str| {
        let mut job = LayoutJob::simple(text.to_string(), font(th.fs_small, W::Regular), th.muted, w);
        job.wrap.max_width = w;
        if let Some(sec) = job.sections.first_mut() {
            sec.format.line_height = Some(th.fs_small * 1.4);
        }
        ui.painter().layout_job(job)
    };
    Lay {
        main,
        size,
        sub: (!s.sub.is_empty()).then(|| small(&s.sub)),
        after: s.after.as_deref().map(small),
    }
}

/// Rows of the main line get the mockup's line box (CSS line-height 1.3).
fn main_h(l: &Lay) -> f32 {
    (l.main.rows.len().max(1) as f32 * w::line_h(l.size)).max(l.main.size().y)
}

fn first_h(l: &Lay) -> f32 {
    main_h(l) + l.sub.as_ref().map_or(0.0, |g| 2.0 + g.size().y)
}

pub fn height(ui: &Ui, s: &Summary, width: f32) -> f32 {
    let l = layout(ui, s, width - 2.0 * PAD_X - ICON - GAP);
    let mut h = first_h(&l).max(ICON + 2.0);
    if let Some(a) = &l.after {
        h += 2.0 * RULE + 1.0 + a.size().y.max(ICON);
    }
    2.0 * PAD_Y + h
}

/// Paint into `rect` (height from [`height`]).
pub fn paint(ui: &Ui, rect: Rect, s: &Summary) {
    let th = th();
    let (bg, ic, _, rule) = colors(s.tone);
    let p = ui.painter();
    let border = if s.tone == Tone::Run { Stroke::new(1.0, th.line) } else { Stroke::NONE };
    p.rect(rect, th.r_card, bg, border, StrokeKind::Inside);
    let tx = rect.left() + PAD_X + ICON + GAP;
    let l = layout(ui, s, rect.right() - PAD_X - tx);
    let y0 = rect.top() + PAD_Y;
    // icon centered on the first text line
    let mh = main_h(&l);
    let first_line = mh / l.main.rows.len().max(1) as f32;
    let ic_c = Pos2::new(rect.left() + PAD_X + ICON / 2.0, y0 + first_line / 2.0);
    if s.spin {
        let tm = ui.ctx().input(|i| i.time) as f32;
        w::icon_rotated(p, ic_c, s.icon, ICON, ic, tm * std::f32::consts::TAU * 0.8);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    } else {
        w::icon(p, ic_c, s.icon, ICON, ic);
    }
    let fh = first_h(&l).max(ICON + 2.0);
    let gh = l.main.size().y;
    w::draw_galley(p, Pos2::new(tx, y0 + (mh - gh) / 2.0), l.main);
    if let Some(sg) = l.sub {
        w::draw_galley(p, Pos2::new(tx, y0 + mh + 2.0), sg);
    }
    if let Some(a) = l.after {
        let ry = y0 + fh + RULE;
        p.hline(egui::Rangef::new(rect.left() + PAD_X, rect.right() - PAD_X), ry + 0.5, Stroke::new(1.0, rule));
        let ay = ry + 1.0 + RULE;
        let line_h = a.rows.first().map_or(a.size().y, |r| r.size.y);
        w::icon(p, Pos2::new(rect.left() + PAD_X + ICON / 2.0, ay + line_h / 2.0), icons::SHIELD_CHECK, ICON, th.safe);
        w::draw_galley(p, Pos2::new(tx, ay), a);
    }
}

/// Allocate a full-width box in `ui` and paint it.
pub fn show(ui: &mut Ui, s: &Summary) -> Rect {
    let width = ui.available_width();
    let h = height(ui, s, width);
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, h), Sense::hover());
    paint(ui, r, s);
    r
}
