//! `--shot=<view>@<file.png>`: render a view with sample data, save a PNG, exit.
//! Views: main, settings, add, empty, notify-offer, notify-progress,
//! notify-done, notify-request, notify-stack; virus scan: scan (window),
//! settings-scan, notify-offer-clean, notify-offer-unknown, notify-offer-threat,
//! notify-scanning, notify-threat, notify-skipped; settings pages:
//! settings-code, settings-downloads, settings-updates, settings-update (newer
//! version known), settings-about, settings-hover-prev / settings-hover-next
//! (nav item above / below the selected one painted as hovered); empty states:
//! empty (no friends), nohist (friend without history); request-new (stranger
//! with an open request and a file: listed once); main-update; main-hover
//! (contact row below the selected one painted as hovered); first start:
//! onboarding; files: drop-friend / drop-empty (cover while dragging, with a
//! selected friend / on the empty start page), staged (dropped files waiting,
//! friends to pick, one hovered), staged-empty (waiting, no friends yet),
//! main-folder (a received folder in the history), notify-folder (folder offer),
//! notify-longpath (friend offer, long download folder cut in the footer);
//! tray popup: popup (a friend picked, running transfers), popup-staged
//! (files dropped first, a friend hovered), popup-empty (no friends yet),
//! popup-sent ("Sent to Finn"), popup-drop (files dragged over it);
//! notify-out (outgoing transfer started from the popup); install screens:
//! setup, uninstall (see `setup.rs`).

use super::app::{HuckApp, View};
use super::settings::Page;
use super::notify::{self, NKind};
use super::theme::th;
use super::w;
use chrono::{Duration as CDur, Local};
use egui::{Pos2, Rect, Ui, Vec2};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;
use huck::model::*;
use huck::scan::{DefenderVerdict, KeyState, ScanPhase, ScanResult, Step, VtVerdict};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SView {
    Main,
    Settings,
    Add,
    Empty,
    NotifyOffer,
    NotifyProgress,
    NotifyDone,
    NotifyRequest,
    NotifyStack,
    Scan,
    SettingsScan,
    NotifyOfferClean,
    NotifyOfferUnknown,
    NotifyOfferThreat,
    NotifyScanning,
    NotifyThreat,
    NotifySkipped,
    SettingsCode,
    SettingsDownloads,
    SettingsUpdates,
    SettingsUpdate,
    SettingsAbout,
    SettingsHoverPrev,
    SettingsHoverNext,
    NoHist,
    RequestNew,
    MainUpdate,
    MainHover,
    Onboarding,
    DropFriend,
    DropEmpty,
    Staged,
    StagedEmpty,
    MainFolder,
    NotifyFolder,
    NotifyLongPath,
    Popup,
    PopupStaged,
    PopupEmpty,
    PopupSent,
    PopupDrop,
    NotifyOut,
}

pub struct Shot {
    pub view: SView,
    pub path: PathBuf,
    frames: u32,
    requested: bool,
    crop: Option<Rect>,
}

impl Shot {
    pub fn parse(spec: &str) -> Self {
        let (v, p) = spec.split_once('@').unwrap_or((spec, ""));
        let view = match v {
            "settings" => SView::Settings,
            "add" => SView::Add,
            "empty" => SView::Empty,
            "notify-offer" => SView::NotifyOffer,
            "notify-progress" => SView::NotifyProgress,
            "notify-done" => SView::NotifyDone,
            "notify-request" => SView::NotifyRequest,
            "notify-stack" => SView::NotifyStack,
            "scan" => SView::Scan,
            "settings-scan" => SView::SettingsScan,
            "notify-offer-clean" => SView::NotifyOfferClean,
            "notify-offer-unknown" => SView::NotifyOfferUnknown,
            "notify-offer-threat" => SView::NotifyOfferThreat,
            "notify-scanning" => SView::NotifyScanning,
            "notify-threat" => SView::NotifyThreat,
            "notify-skipped" => SView::NotifySkipped,
            "settings-code" => SView::SettingsCode,
            "settings-downloads" => SView::SettingsDownloads,
            "settings-updates" => SView::SettingsUpdates,
            "settings-update" => SView::SettingsUpdate,
            "settings-about" => SView::SettingsAbout,
            "settings-hover-prev" => SView::SettingsHoverPrev,
            "settings-hover-next" => SView::SettingsHoverNext,
            "nohist" => SView::NoHist,
            "request-new" => SView::RequestNew,
            "main-update" => SView::MainUpdate,
            "main-hover" => SView::MainHover,
            "onboarding" => SView::Onboarding,
            "drop-friend" => SView::DropFriend,
            "drop-empty" => SView::DropEmpty,
            "staged" => SView::Staged,
            "staged-empty" => SView::StagedEmpty,
            "main-folder" => SView::MainFolder,
            "notify-folder" => SView::NotifyFolder,
            "notify-longpath" => SView::NotifyLongPath,
            "popup" => SView::Popup,
            "popup-staged" => SView::PopupStaged,
            "popup-empty" => SView::PopupEmpty,
            "popup-sent" => SView::PopupSent,
            "popup-drop" => SView::PopupDrop,
            "notify-out" => SView::NotifyOut,
            _ => SView::Main,
        };
        let path = if p.is_empty() {
            PathBuf::from(format!("shots/{v}.png"))
        } else {
            PathBuf::from(p)
        };
        Self {
            view,
            path,
            frames: 0,
            requested: false,
            crop: None,
        }
    }

    pub fn is_notify(&self) -> bool {
        matches!(
            self.view,
            SView::NotifyOffer
                | SView::NotifyProgress
                | SView::NotifyDone
                | SView::NotifyRequest
                | SView::NotifyStack
                | SView::NotifyOfferClean
                | SView::NotifyOfferUnknown
                | SView::NotifyOfferThreat
                | SView::NotifyScanning
                | SView::NotifyThreat
                | SView::NotifySkipped
                | SView::NotifyFolder
                | SView::NotifyLongPath
                | SView::NotifyOut
        )
    }

    pub fn is_popup(&self) -> bool {
        matches!(self.view, SView::Popup | SView::PopupStaged | SView::PopupEmpty | SView::PopupSent | SView::PopupDrop)
    }
}

/// Window size for a shot view.
pub fn window_size(spec: &str) -> Vec2 {
    let s = Shot::parse(spec);
    let th = th();
    if s.is_popup() {
        return Vec2::new(th.popup_w + 2.0 * th.toast_margin, th.popup_h + 2.0 * th.toast_margin);
    }
    match s.view {
        SView::NotifyStack => Vec2::new(860.0, 520.0),
        v if Shot::parse(spec).is_notify() => {
            let _ = v;
            Vec2::new(440.0, 380.0)
        }
        _ => Vec2::new(1000.0, 640.0),
    }
}

pub fn is_notify(app: &HuckApp) -> bool {
    app.shot.as_ref().is_some_and(|s| s.is_notify())
}

pub fn is_popup(app: &HuckApp) -> bool {
    app.shot.as_ref().is_some_and(|s| s.is_popup())
}

/// The tray popup with sample data, on the screenshot wall.
pub fn popup_view(app: &mut HuckApp, ui: &mut Ui, full: Rect) {
    let th = th();
    ui.painter().rect_filled(full, 0.0, th.wall);
    let Some(view) = app.shot.as_ref().map(|s| s.view) else { return };
    let d = demo();
    let mut p = app.popup.take().unwrap_or_else(|| {
        let mut p = super::popup::Popup::new(None);
        match view {
            SView::Popup | SView::PopupDrop => {
                p.flow.sel = Some(d.finn.clone());
                p.shot_drag = view == SView::PopupDrop;
            }
            SView::PopupStaged => {
                let mb = 1024u64 * 1024;
                p.flow.stage.items = vec![
                    super::stage::Staged {
                        path: PathBuf::from(r"C:\Users\you\Pictures\Projekt-Fotos"),
                        name: "Projekt-Fotos".into(),
                        dir: true,
                        stats: Some((24, 1342 * mb)),
                    },
                    super::stage::Staged {
                        path: PathBuf::from(r"C:\Users\you\Music\Mix_final_v3.wav"),
                        name: "Mix_final_v3.wav".into(),
                        dir: false,
                        stats: Some((1, 104 * mb)),
                    },
                ];
                p.shot_hover = Some(d.jonas.clone());
            }
            SView::PopupSent => {
                p.flow.sent = Some(super::popup::Sent {
                    name: "Finn".into(),
                    what: format!("Projekt-Fotos {}", huck::i18n::fill(huck::i18n::t().and_more, &[("n", "1")])),
                    at: std::time::Instant::now(),
                });
            }
            _ => {}
        }
        p
    });
    if view == SView::PopupEmpty {
        app.m.contacts.clear();
        app.m.requests.clear();
        app.m.history.clear();
    }
    let card = Rect::from_min_size(full.min + Vec2::splat(th.toast_margin), Vec2::new(th.popup_w, th.popup_h));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(card).id_salt("popup-shot"));
    let _ = app.popup_ui(&mut child, card, &mut p, false);
    app.popup = Some(p);
}

/// Deterministic id whose avatar color is palette entry `want`.
fn id_for(name: &str, want: usize) -> String {
    let target = th().avatars[want % th().avatars.len()];
    for n in 0..10_000 {
        let id = format!("demo-{name}-{n}");
        if w::avatar_color(&id) == target {
            return id;
        }
    }
    format!("demo-{name}")
}

pub struct Demo {
    pub model: Model,
    pub finn: String,
    pub jonas: String,
    pub sara: String,
    pub kev: String,
}

/// Sample data close to the mockup (runde-2 B3 plus runde-3 groups).
pub fn demo() -> Demo {
    let now = Local::now();
    let today = |h: u32, m: u32| {
        now.date_naive()
            .and_hms_opt(h, m, 0)
            .and_then(|d| d.and_local_timezone(Local).single())
            .unwrap_or(now)
    };
    let yesterday = |h: u32, m: u32| today(h, m) - CDur::days(1);
    // avatar colors as in the mockup
    let finn = id_for("finn", 2);
    let jonas = id_for("jonas", 3);
    let lea = id_for("lea", 4);
    let sara = id_for("sara", 0);
    let kev = id_for("kev", 1);
    let malik = id_for("malik", 5);
    let c = |id: &str, name: &str, kind| Contact {
        id: id.to_string(),
        name: name.into(),
        kind,
        added: yesterday(12, 0),
        token: None,
        notify_pending: false,
    };
    let contacts = vec![
        c(&finn, "Finn", ContactKind::Friend),
        c(&jonas, "Jonas", ContactKind::Friend),
        c(&lea, "Lea", ContactKind::Friend),
        c(&malik, "Malik", ContactKind::Friend),
        c(&kev, "Kev", ContactKind::New),
    ];
    let mut presence = HashMap::new();
    for (id, relay) in [(&finn, Some(false)), (&jonas, None), (&lea, None), (&kev, Some(true))] {
        presence.insert(
            id.clone(),
            Presence {
                online: true,
                relay,
                checked: None,
            },
        );
    }
    let gb = 1024u64 * 1024 * 1024;
    let mb = 1024u64 * 1024;
    let f = |name: &str, size: u64, path: Option<&str>| FileItem {
        name: name.into(),
        size,
        sha256: String::new(),
        path: path.map(PathBuf::from),
        scan: Some(crate_scan_skipped()),
        vt: None,
        defender: None,
        fate: None,
        rel: None,
    };
    let tr = |id: u64, peer: &str, dir, files, at, status, progress| Transfer {
        id,
        peer: peer.to_string(),
        dir,
        files,
        at,
        status,
        progress,
        scan_on: false,
        phase: None,
        folders: Vec::new(),
    };
    let history = vec![
        tr(1, &finn, Dir::In, vec![f("Projekt-Fotos.zip", 640 * mb, Some("C:\\Users\\you\\Downloads\\Huck\\Projekt-Fotos.zip"))], yesterday(21, 14), Status::Done, None),
        tr(2, &finn, Dir::Out, vec![f("Mix_final_v3.wav", 504 * mb, None)], yesterday(21, 40), Status::Done, None),
        tr(
            3,
            &finn,
            Dir::Out,
            vec![f("ranked_clip_4k.mp4", gb * 18 / 10, None)],
            today(14, 30),
            Status::Running,
            Some(Progress {
                done: gb * 112 / 100,
                total: gb * 18 / 10,
                speed: 41.0 * mb as f64,
            }),
        ),
        tr(10, &jonas, Dir::In, vec![f("ranked_clip_4k.mp4", gb * 18 / 10, None)], today(14, 32), Status::Waiting, None),
        tr(
            11,
            &lea,
            Dir::In,
            vec![f("Urlaub_2026.zip", gb * 34 / 10, None), f("Notizen.txt", 12 * 1024, None)],
            today(14, 20),
            Status::Running,
            Some(Progress {
                done: gb * 12 / 10,
                total: gb * 34 / 10,
                speed: 38.0 * mb as f64,
            }),
        ),
        tr(
            12,
            &kev,
            Dir::In,
            vec![f("ShaderPack_v4.zip", 212 * mb, Some("C:\\Users\\you\\Downloads\\Huck\\ShaderPack_v4.zip"))],
            today(14, 38),
            Status::Done,
            None,
        ),
    ];
    let model = Model {
        my_id: "demo-me".into(),
        token: String::new(),
        settings: Settings {
            display_name: "Remo".into(),
            onboarded: true,
            ..Settings::default()
        },
        contacts,
        requests: vec![Request {
            id: sara.clone(),
            name: "Sara".into(),
            at: today(14, 10),
        }],
        blocked: vec![],
        history,
        presence,
        net: NetState::Online,
        add_status: None,
        download_dir: PathBuf::from("C:\\Users\\you\\Downloads\\Huck"),
        vt_key: KeyState::Ok,
        defender_found: true,
    };
    Demo { model, finn, jonas, sara, kev }
}

/// Virus scan sample data (runde-3 mockup): Sara is new and not saved
/// instead of a request; Kev's history shows the three scan outcomes.
/// `pending` adds the offers and the running scan used by the notifications.
pub fn scan_demo(d: &mut Demo, pending: bool) {
    let now = Local::now();
    let today = |h: u32, m: u32| {
        now.date_naive()
            .and_hms_opt(h, m, 0)
            .and_then(|d| d.and_local_timezone(Local).single())
            .unwrap_or(now)
    };
    let mb = 1024u64 * 1024;
    let m = &mut d.model;
    m.requests.clear();
    m.contacts.push(Contact {
        id: d.sara.clone(),
        name: "Sara".into(),
        kind: ContactKind::New,
        added: today(14, 10),
        token: None,
        notify_pending: false,
    });
    m.presence.insert(d.sara.clone(), Presence { online: true, relay: None, checked: None });
    m.history.retain(|t| t.peer != d.kev);
    let file = |name: &str, size: u64, path: Option<&str>, vt: Option<VtVerdict>, def: Option<DefenderVerdict>, scan: Option<ScanResult>| FileItem {
        name: name.into(),
        size,
        sha256: String::new(),
        path: path.map(PathBuf::from),
        scan,
        vt,
        defender: def,
        fate: None,
        rel: None,
    };
    let tr = |id: u64, peer: &str, f: FileItem, at, status, phase| Transfer {
        id,
        peer: peer.to_string(),
        dir: Dir::In,
        files: vec![f],
        at,
        status,
        progress: None,
        scan_on: true,
        phase,
        folders: Vec::new(),
    };
    let exe = 48 * mb / 10;
    let wacatac = "Trojan:Win32/Wacatac.B!ml";
    let clean71 = VtVerdict::Clean { total: 71, since: Some(2025), uploaded: false };
    let kept = "C:\\Users\\you\\AppData\\Roaming\\Huck\\quarantine-kept\\24\\FPS_Boost_Setup.exe";
    let dl = |n: &str| format!("C:\\Users\\you\\Downloads\\Huck\\{n}");
    // Kev's history in the window
    m.history.push(tr(
        26,
        &d.kev,
        file("screenshot_settings.png", 12 * mb / 10, Some(&dl("screenshot_settings.png")), Some(VtVerdict::Unknown), Some(DefenderVerdict::Clean), Some(ScanResult::Clean { by: "defender".into() })),
        today(14, 38),
        Status::Done,
        None,
    ));
    m.history.push(tr(
        27,
        &d.kev,
        file("clip_neu.mp4", 380 * mb, Some(&dl("clip_neu.mp4")), Some(VtVerdict::Unknown), None, Some(ScanResult::UserSkipped)),
        today(14, 39),
        Status::Done,
        None,
    ));
    m.history.push(tr(
        24,
        &d.kev,
        file(
            "FPS_Boost_Setup.exe",
            exe,
            Some(kept),
            Some(VtVerdict::Unknown),
            Some(DefenderVerdict::Threat { name: "Trojan:Win32/Wacatac".into() }),
            Some(ScanResult::Threat { by: "defender".into(), name: "Trojan:Win32/Wacatac".into() }),
        ),
        today(14, 41),
        Status::Quarantined,
        None,
    ));
    m.history.push(tr(
        25,
        &d.sara,
        file("ShaderPack_v4.zip", 212 * mb, Some(&dl("ShaderPack_v4.zip")), Some(clean71.clone()), Some(DefenderVerdict::Clean), Some(ScanResult::Clean { by: "defender".into() })),
        today(14, 33),
        Status::Done,
        None,
    ));
    if !pending {
        return;
    }
    m.history.push(tr(20, &d.sara, file("ShaderPack_v4.zip", 212 * mb, None, Some(clean71), None, None), today(14, 32), Status::Waiting, None));
    m.history.push(tr(21, &d.kev, file("FPS_Boost_Setup.exe", exe, None, Some(VtVerdict::Unknown), None, None), today(14, 40), Status::Waiting, None));
    m.history.push(tr(
        22,
        &d.kev,
        file("FPS_Boost_Setup.exe", exe, None, Some(VtVerdict::Threat { positives: 34, total: 71, name: wacatac.into() }), None, None),
        today(14, 40),
        Status::Waiting,
        None,
    ));
    m.history.push(tr(
        23,
        &d.kev,
        file("FPS_Boost_Setup.exe", exe, None, Some(VtVerdict::Unknown), None, None),
        today(14, 41),
        Status::Verifying,
        Some(ScanPhase { step: Step::Defender, index: 0, count: 1 }),
    ));
}

/// Updater state for a shot: a newer version for `settings-update` and
/// `main-update`, otherwise "up to date, checked just now".
pub fn update_state(spec: &str) -> huck::update::State {
    use huck::update::{Phase, Release, State, Version};
    let view = Shot::parse(spec).view;
    let mut st = State {
        phase: Phase::UpToDate,
        checked: Some(Local::now()),
        ..State::default()
    };
    if matches!(view, SView::SettingsUpdate | SView::MainUpdate) {
        st.phase = Phase::Available;
        st.release = Some(Release {
            version: Version::parse("0.2.0").unwrap_or_else(Version::current),
            tag: "v0.2.0".into(),
            notes: concat!(
                "- Settings open as a full view with their own navigation\n",
                "- Calmer empty states\n",
                "- Self-update with signed releases\n\n",
                "## Fixes\n",
                "- Someone who sent a request and a file is listed only once",
            )
            .into(),
            exe_url: None,
            sig_url: None,
            size: 0,
        });
    }
    st
}

/// A received folder (and, with `waiting`, the same folder as an open offer).
fn folder_demo(m: &mut Model, peer: &str, waiting: bool) {
    let mb = 1024u64 * 1024;
    let root = "Projekt-Fotos";
    let dest = PathBuf::from(r"C:\Users\you\Downloads\Huck\Projekt-Fotos");
    let mut files = Vec::new();
    for i in 0..24u64 {
        let sub = if i < 10 { "Tag 1" } else { "Tag 2" };
        let name = format!("IMG_{:04}.jpg", 4810 + i);
        files.push(FileItem {
            name: name.clone(),
            size: 52 * mb + i * 3 * mb,
            sha256: String::new(),
            path: (!waiting).then(|| dest.join(sub).join(&name)),
            scan: Some(ScanResult::Skipped),
            vt: None,
            defender: None,
            fate: None,
            rel: Some(format!("{root}/{sub}/{name}")),
        });
    }
    let now = Local::now();
    m.history.push(Transfer {
        id: if waiting { 31 } else { 30 },
        peer: peer.to_string(),
        dir: Dir::In,
        files,
        at: now,
        status: if waiting { Status::Waiting } else { Status::Done },
        progress: None,
        scan_on: false,
        phase: None,
        folders: vec![Folder {
            name: root.into(),
            dirs: vec![root.into(), format!("{root}/Tag 1"), format!("{root}/Tag 2"), format!("{root}/Auswahl")],
            path: (!waiting).then_some(dest),
            kept: false,
        }],
    });
}

fn crate_scan_skipped() -> huck::scan::ScanResult {
    huck::scan::ScanResult::Skipped
}

pub fn setup(app: &mut HuckApp, view: SView) {
    let mut d = demo();
    if matches!(view, SView::Scan) {
        scan_demo(&mut d, false);
    }
    app.m = d.model;
    app.sel = Some(d.finn.clone());
    app.unread.insert(d.jonas.clone(), 2);
    let page = match view {
        SView::Settings => Some(Page::General),
        SView::SettingsScan => Some(Page::Scan),
        SView::SettingsCode | SView::SettingsHoverPrev | SView::SettingsHoverNext => Some(Page::Code),
        SView::SettingsDownloads => Some(Page::Downloads),
        SView::SettingsUpdates | SView::SettingsUpdate => Some(Page::Updates),
        SView::SettingsAbout => Some(Page::About),
        _ => None,
    };
    if let Some(p) = page {
        app.view = View::Settings;
        app.set_page = p;
        // placeholder, shown only as dots
        app.vt_draft = "0".repeat(64);
        app.m.blocked = vec![Blocked { id: "demo-blocked".into(), name: "spam_account_77".into() }];
    }
    match view {
        SView::SettingsHoverPrev => app.shot_hover = Some(0),
        SView::SettingsHoverNext => app.shot_hover = Some(2),
        // the row right below the selected one, hovered: the fills keep a gap
        SView::MainHover => app.shot_row_hover = Some(d.jonas.clone()),
        SView::RequestNew => {
            // sent a request and a file: listed once, under "new", with the request on the row
            app.m.contacts.push(Contact {
                id: d.sara.clone(),
                name: "Sara".into(),
                kind: ContactKind::New,
                added: Local::now(),
                token: None,
                notify_pending: false,
            });
            app.sel = Some(d.sara.clone());
        }
        SView::NoHist => {
            app.sel = Some(d.kev.clone());
            app.m.history.retain(|t| t.peer != d.kev);
        }
        SView::Scan => app.sel = Some(d.kev.clone()),
        SView::Onboarding => {
            app.m.settings.onboarded = false;
            app.name_draft = "Remo".into();
        }
        SView::DropFriend => app.shot_drag = true,
        SView::DropEmpty | SView::StagedEmpty => {
            app.m.contacts.clear();
            app.m.requests.clear();
            app.m.history.clear();
            app.sel = None;
            app.shot_drag = view == SView::DropEmpty;
        }
        SView::MainFolder => folder_demo(&mut app.m, &d.finn, false),
        _ => {}
    }
    if matches!(view, SView::Staged | SView::StagedEmpty) {
        let mb = 1024u64 * 1024;
        app.stage.items = vec![
            super::stage::Staged {
                path: PathBuf::from(r"C:\Users\you\Pictures\Projekt-Fotos"),
                name: "Projekt-Fotos".into(),
                dir: true,
                stats: Some((24, 1342 * mb)),
            },
            super::stage::Staged {
                path: PathBuf::from(r"C:\Users\you\Music\Mix_final_v3.wav"),
                name: "Mix_final_v3.wav".into(),
                dir: false,
                stats: Some((1, 104 * mb)),
            },
        ];
        if view == SView::Staged {
            app.shot_row_hover = Some(d.jonas.clone());
        }
    }
    match view {
        SView::Add => {
            app.open_add();
            app.add_code = "huck1sampleplaceholdercodeforthescreenshotonly".into();
        }
        SView::Empty => {
            app.m.contacts.clear();
            app.m.requests.clear();
            app.m.history.clear();
            app.sel = None;
        }
        _ => {}
    }
    let _ = d.sara;
}

/// Notification previews: cards drawn on a wall background, cropped later.
pub fn notify_view(app: &mut HuckApp, ui: &mut Ui, full: Rect) {
    let th = th();
    ui.painter().rect_filled(full, 0.0, th.wall);
    let Some(view) = app.shot.as_ref().map(|s| s.view) else { return };
    let mut d = demo();
    let mut m = app.m.clone();
    // the progress shot shows Lea's running download, the offer Jonas' clip
    let kinds: Vec<NKind> = match view {
        SView::NotifyOffer | SView::NotifyLongPath => vec![NKind::Offer(13)],
        SView::NotifyProgress => vec![NKind::Offer(11)],
        SView::NotifyDone => vec![NKind::Offer(25)],
        SView::NotifyRequest => vec![NKind::Request(d.sara.clone())],
        SView::NotifyOfferClean => vec![NKind::Offer(20)],
        SView::NotifyOfferUnknown => vec![NKind::Offer(21)],
        SView::NotifyOfferThreat => vec![NKind::Offer(22)],
        SView::NotifyScanning => vec![NKind::Offer(23)],
        SView::NotifyThreat => vec![NKind::Offer(24)],
        SView::NotifySkipped => vec![NKind::Offer(27)],
        SView::NotifyFolder => vec![NKind::Offer(31)],
        SView::NotifyOut => vec![NKind::Out(3)],
        _ => vec![NKind::Request(d.sara.clone()), NKind::Offer(10), NKind::Offer(11), NKind::Offer(12)],
    };
    m.requests = d.model.requests.clone();
    if matches!(view, SView::NotifyOffer | SView::NotifyLongPath) {
        // the mockup's friend notification: Finn sends the clip
        if let Some(mut tr) = m.transfer(10).cloned() {
            tr.id = 13;
            tr.peer = d.finn.clone();
            m.history.push(tr);
        }
    }
    if view == SView::NotifyFolder {
        folder_demo(&mut m, &d.finn, true);
    }
    if view == SView::NotifyLongPath {
        // footer "Saves to ...": a long download folder is cut at the front
        m.download_dir = PathBuf::from(r"C:\Users\you\AppData\Local\Temp\Empfangen-vom-Testkollegen-mit-langem-Namen\toss-testkollege-downloads");
    }
    if !matches!(view, SView::NotifyRequest | SView::NotifyStack | SView::NotifyOffer | SView::NotifyLongPath | SView::NotifyProgress | SView::NotifyFolder | SView::NotifyOut) {
        scan_demo(&mut d, true);
        m = d.model.clone();
    }
    let mg = th.toast_margin;
    let two_cols = kinds.len() > 2;
    let col_x = |c: usize| {
        if two_cols {
            full.left() + mg + c as f32 * (th.toast_w + 2.0 * mg)
        } else {
            full.left() + (full.width() - th.toast_w) / 2.0
        }
    };
    let mut y = full.top() + mg;
    let mut bounds: Option<Rect> = None;
    let half = kinds.len().div_ceil(2);
    for (i, k) in kinds.into_iter().enumerate() {
        if two_cols && i == half {
            y = full.top() + mg;
        }
        let col = if two_cols && i >= half { 1 } else { 0 };
        let r = Rect::from_min_size(Pos2::new(col_x(col), y), Vec2::new(th.toast_w, 400.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
        let mut acts = Vec::new();
        // crop to the card's real size, not the constant
        let size = notify::card(&mut child, &m, &k, &mut acts);
        let cr = Rect::from_min_size(r.min, size);
        bounds = Some(bounds.map_or(cr, |b| b.union(cr)));
        y += size.y + th.toast_gap;
    }
    if let (Some(s), Some(b)) = (app.shot.as_mut(), bounds) {
        s.crop = Some(b.expand(mg));
    }
}

/// Count frames, request the screenshot, save it, close.
pub fn step(app: &mut HuckApp, ctx: &egui::Context) {
    let Some(s) = app.shot.as_mut() else { return };
    s.frames += 1;
    ctx.request_repaint_after(Duration::from_millis(30));
    if !s.requested && s.frames >= 20 {
        s.requested = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        return;
    }
    let img = ctx.input(|i| {
        i.raw.events.iter().find_map(|e| match e {
            egui::Event::Screenshot { image, .. } => Some(image.clone()),
            _ => None,
        })
    });
    let Some(img) = img else {
        if s.frames > 400 {
            eprintln!("[shot] no screenshot event");
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        return;
    };
    let ppp = img.width() as f32 / ctx.content_rect().width();
    let (x0, y0, w, h) = match s.crop {
        Some(r) => {
            let x0 = ((r.left() * ppp).max(0.0)) as usize;
            let y0 = ((r.top() * ppp).max(0.0)) as usize;
            let x1 = ((r.right() * ppp) as usize).min(img.width());
            let y1 = ((r.bottom() * ppp) as usize).min(img.height());
            (x0, y0, x1 - x0, y1 - y0)
        }
        None => (0, 0, img.width(), img.height()),
    };
    let mut buf = Vec::with_capacity(w * h * 4);
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            let c = img[(x, y)];
            buf.extend_from_slice(&[c.r(), c.g(), c.b(), 255]);
        }
    }
    if let Some(p) = s.path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    match image::save_buffer(&s.path, &buf, w as u32, h as u32, image::ExtendedColorType::Rgba8) {
        Ok(()) => eprintln!("[shot] saved {}", s.path.display()),
        Err(e) => eprintln!("[shot] save failed: {e}"),
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
}
