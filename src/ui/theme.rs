//! The whole look in one place: colors, radii, spacing, font sizes, fonts.
//! No other UI file contains color values or magic sizes for the brand look;
//! a redesign swaps the `THEME` constant (and `brand.rs` / `assets/brand` for
//! name and logo).
//!
//! Look: Huck (R1 of the brand round): near black with volt yellow-green,
//! Archivo with wide extra-bold headings, avatars as rounded squares like the
//! block in the logo. Color roles follow the brand palette: `accent` sends,
//! accepts and shows progress, `safe` (blue) belongs to checks and
//! encryption, `warn` to unknown and new, `bad` to threats and errors.

use egui::epaint::text::{FontTweak, VariationCoords};
use egui::{Color32, FontFamily, FontId};
use std::sync::Arc;

const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

pub struct Theme {
    // ---- surfaces and text (brand roles in brackets)
    /// Window background behind the two panels [bg].
    pub window: Color32,
    /// Input fields, file box in notifications, code box [bg].
    pub bg: Color32,
    /// Sidebar, history panel, notifications, dialog [surface].
    pub s1: Color32,
    /// Cards, buttons, icon tiles, selected list item [raised].
    pub s2: Color32,
    /// Hover on raised things (buttons, tiles).
    pub s3: Color32,
    /// Hover on list items that sit on `s1`; quieter than the selection.
    pub hover: Color32,
    pub line: Color32,
    /// Separator dots in status lines.
    pub line2: Color32,
    /// Track of progress bars and switches.
    pub track: Color32,
    pub text: Color32,
    pub muted: Color32,
    /// Send, accept, progress, accent text [send / link].
    pub accent: Color32,
    /// Text and icons on accent fills [onSend].
    pub on_accent: Color32,
    /// Online.
    pub ok: Color32,
    /// Checks and encryption [safe].
    pub safe: Color32,
    pub safe_bg: Color32,
    pub safe_line: Color32,
    pub warn: Color32,
    pub warn_bg: Color32,
    pub warn_line: Color32,
    pub bad: Color32,
    pub bad_bg: Color32,
    pub bad_line: Color32,
    /// Text on red (danger) buttons.
    pub on_bad: Color32,
    /// Own history items.
    pub me_bg: Color32,
    pub me_line: Color32,
    /// Dashed drop zone border.
    pub dash: Color32,
    /// Notification border.
    pub toast_line: Color32,
    /// Background behind notification previews in screenshots (desktop).
    pub wall: Color32,
    /// Ring around the online dot (matches the sidebar).
    pub dot_ring: Color32,
    /// Dimming layer behind dialogs.
    pub scrim: Color32,
    /// Cover over the content area while files are dragged over the window.
    pub drop_scrim: Color32,
    pub shadow: Color32,
    /// Close button hover in the title bar.
    pub close_hover: Color32,
    pub close_hover_text: Color32,
    pub avatars: [Color32; 6],
    pub avatar_text: Color32,
    pub self_avatar: Color32,
    /// Opacity of offline avatars and names.
    pub offline_alpha: f32,

    // ---- radii
    pub r_panel: f32,
    pub r_card: f32,
    pub r_item: f32,
    pub r_btn: f32,
    pub r_tile: f32,
    pub r_avatar: f32,
    pub r_small: f32,
    pub r_tag: f32,
    pub r_set: f32,
    pub r_input: f32,
    pub r_dialog: f32,
    pub r_toast: f32,
    pub r_pbar: f32,

    // ---- layout (logical px)
    pub titlebar_h: f32,
    pub winbtn_w: f32,
    pub winbtn_h: f32,
    /// Mark and wordmark in the title bar (heights).
    pub logo_mark: f32,
    pub logo_word: f32,
    pub pad: f32,
    pub sidebar_w: f32,
    pub row_h: f32,
    pub item_gap: f32,
    /// History cards: normal and with progress or a scan box.
    pub card_w: f32,
    pub card_wide_w: f32,
    pub pbar_w: f32,
    pub pbar_h: f32,
    /// Side of the tilted block at the tip of a progress bar.
    pub pbar_tip: f32,
    pub drop_h: f32,
    pub toast_w: f32,
    pub toast_margin: f32,
    pub toast_gap: f32,
    /// Max width of a settings page (centered in the content panel).
    pub set_w: f32,
    /// Card with the staged files.
    pub stage_w: f32,
    /// Tray popup (logical px) and its gap to taskbar and screen edge.
    pub popup_w: f32,
    pub popup_h: f32,
    pub popup_edge: f32,
    /// Column of the first-start screen.
    pub onboard_w: f32,
    /// Settings navigation panel (as wide as the friends list).
    pub set_nav_w: f32,
    pub nav_item_h: f32,
    /// Gap between navigation items: hover and selection fills never touch.
    pub nav_gap: f32,
    /// Empty-state choice cards (no friends yet).
    pub choice_w: f32,
    pub dialog_w: f32,
    pub btn_h: f32,
    pub btn_sm_h: f32,
    pub btn_lg_h: f32,
    pub input_h: f32,
    pub switch_w: f32,
    pub switch_h: f32,

    // ---- font sizes
    pub fs_tiny: f32,
    pub fs_small: f32,
    pub fs_ui: f32,
    pub fs_body: f32,
    pub fs_title: f32,
    pub fs_h3: f32,
    /// Settings page titles and empty-state headings.
    pub fs_page: f32,
    /// Heading of the first-start screen.
    pub fs_hero: f32,
    /// Transfer speed (big number in volt).
    pub fs_speed: f32,
    /// Dot size of the hidden code in the settings (the sidebar uses 4).
    pub code_dot: f32,
    /// Line box as a multiple of the font size (CSS `line-height` of the
    /// mockup); text is centered in it where the layout follows the mockup.
    pub lh: f32,
    /// Letter spacing of caps labels (px).
    pub caps_spacing: f32,
    pub icon: f32,
    pub icon_small: f32,
    pub icon_file: f32,
}

pub const THEME: Theme = Theme {
    window: hex(0x0d0d0e),
    bg: hex(0x0d0d0e),
    s1: hex(0x141415),
    s2: hex(0x1c1c1e),
    s3: hex(0x29292a),
    hover: hex(0x18181a),
    line: hex(0x2a2a2d),
    line2: hex(0x525251),
    track: hex(0x313133),
    text: hex(0xf2f2ec),
    muted: hex(0x9b9b95),
    accent: hex(0xc6f135),
    on_accent: hex(0x0d0d0e),
    ok: hex(0xc6f135),
    safe: hex(0x5ec4ff),
    safe_bg: hex(0x1b262c),
    safe_line: hex(0x2a495b),
    warn: hex(0xffb224),
    warn_bg: hex(0x2c2416),
    warn_line: hex(0x5a431a),
    bad: hex(0xff5b4f),
    bad_bg: hex(0x2c1b1b),
    bad_line: hex(0x5a2926),
    on_bad: hex(0x0d0d0e),
    me_bg: hex(0x24261f),
    me_line: hex(0x4c562f),
    dash: hex(0x5d5d5c),
    toast_line: hex(0x414142),
    wall: hex(0x23262b),
    dot_ring: hex(0x141415),
    scrim: Color32::from_rgba_premultiplied(0, 0, 0, 160),
    drop_scrim: Color32::from_rgba_premultiplied(12, 12, 13, 235),
    shadow: Color32::from_rgba_premultiplied(0, 0, 0, 110),
    close_hover: hex(0xc42b1c),
    close_hover_text: hex(0xffffff),
    avatars: [
        hex(0xffd27a),
        hex(0xb9c6ff),
        hex(0xc6f135),
        hex(0xffb48a),
        hex(0xd3bcff),
        hex(0x8c8780),
    ],
    avatar_text: hex(0x14110f),
    self_avatar: hex(0xc6f135),
    offline_alpha: 0.5,

    r_panel: 12.0,
    r_card: 10.0,
    r_item: 9.0,
    r_btn: 8.0,
    r_tile: 9.0,
    r_avatar: 9.0,
    r_small: 7.0,
    r_tag: 5.0,
    r_set: 12.0,
    r_input: 8.0,
    r_dialog: 12.0,
    r_toast: 12.0,
    r_pbar: 2.0,

    titlebar_h: 42.0,
    winbtn_w: 42.0,
    winbtn_h: 32.0,
    logo_mark: 18.0,
    logo_word: 13.0,
    pad: 10.0,
    sidebar_w: 272.0,
    row_h: 42.0,
    item_gap: 4.0,
    card_w: 400.0,
    card_wide_w: 440.0,
    pbar_w: 250.0,
    pbar_h: 8.0,
    pbar_tip: 14.0,
    drop_h: 92.0,
    toast_w: 380.0,
    toast_margin: 18.0,
    toast_gap: 10.0,
    set_w: 560.0,
    stage_w: 480.0,
    popup_w: 360.0,
    popup_h: 480.0,
    popup_edge: 12.0,
    onboard_w: 340.0,
    set_nav_w: 272.0,
    nav_item_h: 36.0,
    nav_gap: 6.0,
    choice_w: 232.0,
    dialog_w: 440.0,
    btn_h: 32.0,
    btn_sm_h: 28.0,
    btn_lg_h: 38.0,
    input_h: 36.0,
    switch_w: 36.0,
    switch_h: 20.0,

    fs_tiny: 10.5,
    fs_small: 12.5,
    fs_ui: 13.0,
    fs_body: 14.0,
    fs_title: 15.5,
    fs_h3: 15.0,
    fs_page: 20.0,
    fs_hero: 26.0,
    fs_speed: 20.0,
    code_dot: 6.0,
    lh: 1.3,
    caps_spacing: 0.95,
    icon: 17.0,
    icon_small: 13.0,
    icon_file: 18.0,
};

pub fn th() -> &'static Theme {
    &THEME
}

/// Color with alpha (0..1).
pub fn alpha(c: Color32, a: f32) -> Color32 {
    let [r, g, b, _] = c.to_array();
    Color32::from_rgba_unmultiplied(r, g, b, (255.0 * a.clamp(0.0, 1.0)) as u8)
}

/// Font cuts. Archivo is one variable font; every cut is a named family with
/// its own `wdth`/`wght` coordinates (CSS `font-stretch` / `font-weight`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum W {
    /// 400, normal width: body text.
    Regular,
    /// 500.
    Medium,
    /// 600: file names, own name, links.
    Semibold,
    /// 700: avatar initials, tags.
    Bold,
    /// Width 125, 800: headings, the transfer speed.
    Head,
    /// Width 125, 700: caps labels and day separators.
    Caps,
    /// Width 110, 700: buttons.
    Button,
    /// Width 112, 800: the name in a notification.
    Name,
    Mono,
    Icon,
}

/// (family name, wdth, wght) of every Archivo cut except the default.
const CUTS: [(W, &str, f32, f32); 7] = [
    (W::Medium, "archivo-500", 100.0, 500.0),
    (W::Semibold, "archivo-600", 100.0, 600.0),
    (W::Bold, "archivo-700", 100.0, 700.0),
    (W::Head, "archivo-125-800", 125.0, 800.0),
    (W::Caps, "archivo-125-700", 125.0, 700.0),
    (W::Button, "archivo-110-700", 110.0, 700.0),
    (W::Name, "archivo-112-800", 112.0, 800.0),
];

pub fn font(size: f32, w: W) -> FontId {
    let fam = match w {
        W::Regular => FontFamily::Proportional,
        W::Mono => FontFamily::Monospace,
        W::Icon => FontFamily::Name(Arc::from("icons")),
        other => FontFamily::Name(Arc::from(CUTS.iter().find(|c| c.0 == other).map_or("archivo-600", |c| c.1))),
    };
    FontId::new(size, fam)
}

const ARCHIVO: &[u8] = include_bytes!("../../assets/fonts/Archivo[wdth,wght].ttf");

fn archivo(wdth: f32, wght: f32) -> egui::FontData {
    egui::FontData::from_static(ARCHIVO).tweak(FontTweak {
        coords: VariationCoords::new([(b"wdth", wdth), (b"wght", wght)]),
        ..FontTweak::default()
    })
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("archivo".into(), Arc::new(archivo(100.0, 400.0)));
    for (_, name, wdth, wght) in CUTS {
        fonts.font_data.insert(name.into(), Arc::new(archivo(wdth, wght)));
    }
    fonts
        .font_data
        .insert("GeistMono".into(), Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/GeistMono.ttf"))));
    fonts
        .font_data
        .insert("Lucide".into(), Arc::new(egui::FontData::from_static(include_bytes!("../../assets/fonts/lucide.ttf"))));

    // egui's own fonts stay behind as fallback (names in other scripts, emoji)
    let fallback: Vec<String> = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "archivo".into());
    fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "GeistMono".into());
    for (_, name, _, _) in CUTS {
        let mut fam = vec![name.to_string()];
        fam.extend(fallback.iter().cloned());
        fonts.families.insert(FontFamily::Name(Arc::from(name)), fam);
    }
    fonts.families.insert(FontFamily::Name(Arc::from("icons")), vec!["Lucide".into()]);
    ctx.set_fonts(fonts);
}

pub fn style(ctx: &egui::Context) {
    use egui::{Stroke, TextStyle, Vec2, Visuals};
    let t = th();
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, font(t.fs_small, W::Regular)),
            (TextStyle::Body, font(t.fs_body, W::Regular)),
            (TextStyle::Button, font(t.fs_ui, W::Button)),
            (TextStyle::Monospace, font(t.fs_ui, W::Mono)),
            (TextStyle::Heading, font(t.fs_h3, W::Head)),
        ]
        .into();
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.scroll.bar_width = 6.0;
        style.spacing.scroll.floating = true;
        let v = &mut style.visuals;
        *v = Visuals::dark();
        v.panel_fill = Color32::TRANSPARENT;
        v.window_fill = t.s1;
        v.extreme_bg_color = t.bg;
        v.override_text_color = Some(t.text);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, t.muted);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, t.text);
        v.widgets.active.fg_stroke = Stroke::new(1.0, t.text);
        v.widgets.inactive.bg_fill = t.s3;
        v.widgets.hovered.bg_fill = t.muted;
        v.widgets.active.bg_fill = t.text;
        v.selection.stroke = Stroke::new(1.0, t.accent);
        v.selection.bg_fill = alpha(t.accent, 0.28);
        v.text_cursor.stroke = Stroke::new(1.5, t.accent);
        v.hyperlink_color = t.accent;
    });
}
