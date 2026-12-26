use eframe::egui::{self, Color32, CornerRadius, Margin, Shadow, Stroke, TextStyle};
use std::sync::{Arc, OnceLock};

/// KDE Kirigami 6 / Breeze standard layout & sizing units
/// (<https://develop.kde.org/hig/layout/>).
pub mod units {
    /// Tightly related controls, or gap between a title/subtitle group and its content.
    pub const SMALL_SPACING: f32 = 4.0;
    /// Adjacent items in a toolbar (buttons, inputs).
    pub const MEDIUM_SPACING: f32 = 6.0;
    /// Distinct groups of controls/text, and padding from window/page edges.
    pub const LARGE_SPACING: f32 = 8.0;
    /// Standard Plasma 6 Breeze / Kirigami 6.2+ corner radius (`Units.cornerRadius`).
    pub const CORNER_RADIUS: u8 = 5;
    /// Base grid unit (`Units.gridUnit`).
    #[allow(dead_code)]
    pub const GRID_UNIT: f32 = 18.0;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

impl ThemeMode {
    pub fn from_env() -> Self {
        match std::env::var("MPMB_THEME")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "light" => Self::Light,
            _ => Self::Dark,
        }
    }

    pub fn as_env(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }
}

/// Parse an `R,G,B` color triplet from KDE's `kdeglobals` / `.colors` INI files.
fn parse_kde_rgb(raw: &str) -> Option<Color32> {
    let mut parts = raw.trim().split(',');
    let r: u8 = parts.next()?.trim().parse().ok()?;
    let g: u8 = parts.next()?.trim().parse().ok()?;
    let b: u8 = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(Color32::from_rgb(r, g, b))
}

/// Extract a custom `[General] AccentColor` from `kdeglobals` text if present.
fn parse_kde_accent_from_ini(contents: &str) -> Option<Color32> {
    let mut in_general = false;
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_general = trimmed == "[General]";
            continue;
        }
        if in_general {
            if let Some(rest) = trimmed.strip_prefix("AccentColor=") {
                return parse_kde_rgb(rest);
            }
        }
    }
    None
}

/// Read the user's live Plasma accent color from `~/.config/kdeglobals` once per process
/// (per KDE HIG dynamic system color integration), falling back to Breeze Blue.
fn system_kde_accent() -> Option<Color32> {
    static CACHED: OnceLock<Option<Color32>> = OnceLock::new();
    *CACHED.get_or_init(|| {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config"))
            })?;
        let text = std::fs::read_to_string(base.join("kdeglobals")).ok()?;
        parse_kde_accent_from_ini(&text)
    })
}

/// Blend an accent color toward dark/light surface so primary button labels stay >= 4.5:1 WCAG AA.
fn derive_accent_fill(accent: Color32, text: Color32, dark_mode: bool) -> Color32 {
    if contrast(accent, text) >= 4.5 {
        return accent;
    }
    let anchor = if dark_mode {
        Color32::from_rgb(20, 22, 24)
    } else {
        Color32::from_rgb(16, 40, 64)
    };
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..10 {
        let mid = (lo + hi) / 2.0;
        if contrast(accent.lerp_to_gamma(anchor, mid), text) >= 4.7 {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    accent.lerp_to_gamma(anchor, hi)
}

/// KDE Plasma Breeze Dark / Breeze Light color palette, matching
/// `/usr/share/color-schemes/BreezeDark.colors` and `BreezeLight.colors`
/// with live Plasma accent color integration from `~/.config/kdeglobals`.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub canvas_bg: Color32,
    pub panel_bg: Color32,
    pub toolbar_bg: Color32,
    pub card_bg: Color32,
    pub card_stroke: Color32,
    pub dialog_stroke: Color32,
    pub button_stroke: Color32,
    pub view_bg: Color32,
    pub view_alt_bg: Color32,
    pub accent: Color32,
    pub accent_fill: Color32,
    pub accent_text: Color32,
    pub accent_soft: Color32,
    pub link: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub ok: Color32,
    pub ok_bg: Color32,
    pub warn: Color32,
    pub warn_bg: Color32,
    pub err: Color32,
    pub err_bg: Color32,
    pub ro_badge_bg: Color32,
    pub widget_hover_fill: Color32,
    pub widget_hover_stroke: Color32,
    pub widget_selected_stroke: Color32,
    pub page_shadow: Shadow,
}

impl Palette {
    pub fn for_mode(mode: ThemeMode) -> Self {
        Self::from_accent(mode, system_kde_accent())
    }

    pub fn from_accent(mode: ThemeMode, custom_accent: Option<Color32>) -> Self {
        let breeze_blue = Color32::from_rgb(61, 174, 233); // #3daee9
        let accent = custom_accent.unwrap_or(breeze_blue);
        match mode {
            // KDE Breeze Dark (BreezeDark.colors)
            ThemeMode::Dark => {
                let accent_text = Color32::from_rgb(252, 252, 252);
                let accent_fill = if custom_accent.is_some() {
                    derive_accent_fill(accent, accent_text, true)
                } else {
                    Color32::from_rgb(30, 87, 116) // #1e5774 [Colors:Button] BackgroundAlternate
                };
                let accent_soft = if custom_accent.is_some() {
                    accent.lerp_to_gamma(Color32::from_rgb(32, 35, 38), 0.58)
                } else {
                    Color32::from_rgb(30, 87, 116) // #1e5774 [Colors:Selection] BackgroundAlternate
                };
                Self {
                    canvas_bg: Color32::from_rgb(27, 30, 32), // #1b1e20 recessed Okular-style canvas
                    panel_bg: Color32::from_rgb(32, 35, 38), // #202326 [Colors:Window] BackgroundNormal
                    toolbar_bg: Color32::from_rgb(41, 44, 48), // #292c30 [Colors:Header] BackgroundNormal
                    card_bg: Color32::from_rgb(41, 44, 48), // #292c30 [Colors:Button] BackgroundNormal
                    card_stroke: Color32::from_rgb(58, 63, 69), // #3a3f45 Breeze hairline separator
                    dialog_stroke: Color32::from_rgb(82, 89, 97), // #525961 HIG dark-mode overlay outline
                    button_stroke: Color32::from_rgb(75, 81, 88), // #4b5158 Breeze button outline
                    view_bg: Color32::from_rgb(20, 22, 24), // #141618 [Colors:View] BackgroundNormal
                    view_alt_bg: Color32::from_rgb(29, 31, 34), // #1d1f22 [Colors:View] BackgroundAlternate
                    accent,
                    accent_fill,
                    accent_text,
                    accent_soft,
                    link: custom_accent.unwrap_or(Color32::from_rgb(29, 153, 243)),
                    text_primary: Color32::from_rgb(252, 252, 252), // #fcfcfc ForegroundNormal
                    text_secondary: Color32::from_rgb(161, 169, 177), // #a1a9b1 ForegroundInactive
                    text_muted: Color32::from_rgb(127, 140, 141),
                    ok: Color32::from_rgb(39, 174, 96), // #27ae60 ForegroundPositive
                    ok_bg: Color32::from_rgba_unmultiplied(39, 174, 96, 32),
                    warn: Color32::from_rgb(246, 116, 0), // #f67400 ForegroundNeutral
                    warn_bg: Color32::from_rgba_unmultiplied(246, 116, 0, 34),
                    err: Color32::from_rgb(218, 68, 83), // #da4453 ForegroundNegative
                    err_bg: Color32::from_rgba_unmultiplied(218, 68, 83, 34),
                    ro_badge_bg: Color32::from_rgb(47, 51, 56),
                    widget_hover_fill: Color32::from_rgba_unmultiplied(
                        accent.r(),
                        accent.g(),
                        accent.b(),
                        34,
                    ),
                    widget_hover_stroke: Color32::from_rgba_unmultiplied(
                        accent.r(),
                        accent.g(),
                        accent.b(),
                        220,
                    ),
                    widget_selected_stroke: Color32::from_rgba_unmultiplied(
                        accent.r(),
                        accent.g(),
                        accent.b(),
                        240,
                    ),
                    page_shadow: Shadow {
                        offset: [0, 3],
                        blur: 12,
                        spread: 0,
                        color: Color32::from_black_alpha(105),
                    },
                }
            }
            // KDE Breeze Light (BreezeLight.colors)
            ThemeMode::Light => {
                let accent_text = Color32::from_rgb(255, 255, 255);
                let accent_fill = if custom_accent.is_some() {
                    derive_accent_fill(accent, accent_text, false)
                } else {
                    Color32::from_rgb(36, 115, 168) // #2473a8 AA-contrast Breeze Blue primary action
                };
                let accent_soft = if custom_accent.is_some() {
                    accent.lerp_to_gamma(Color32::from_rgb(255, 255, 255), 0.65)
                } else {
                    Color32::from_rgb(163, 212, 250) // #a3d4fa [Colors:Selection] BackgroundAlternate
                };
                Self {
                    canvas_bg: Color32::from_rgb(223, 225, 227), // #dfe1e3 recessed canvas
                    panel_bg: Color32::from_rgb(239, 240, 241), // #eff0f1 [Colors:Window] BackgroundNormal
                    toolbar_bg: Color32::from_rgb(222, 224, 226), // #dee0e2 [Colors:Header] BackgroundNormal
                    card_bg: Color32::from_rgb(252, 252, 252), // #fcfcfc [Colors:Button] BackgroundNormal
                    card_stroke: Color32::from_rgb(189, 195, 199), // #bdc3c7 Breeze Light hairline
                    dialog_stroke: Color32::from_rgb(156, 164, 170), // HIG overlay outline
                    button_stroke: Color32::from_rgb(176, 182, 187),
                    view_bg: Color32::from_rgb(255, 255, 255), // #ffffff [Colors:View] BackgroundNormal
                    view_alt_bg: Color32::from_rgb(247, 247, 247), // #f7f7f7 [Colors:View] BackgroundAlternate
                    accent,
                    accent_fill,
                    accent_text,
                    accent_soft,
                    link: Color32::from_rgb(41, 128, 185),
                    text_primary: Color32::from_rgb(35, 38, 41), // #232629 ForegroundNormal
                    text_secondary: Color32::from_rgb(112, 125, 138), // #707d8a ForegroundInactive
                    text_muted: Color32::from_rgb(127, 140, 141),
                    ok: Color32::from_rgb(39, 174, 96),
                    ok_bg: Color32::from_rgba_unmultiplied(39, 174, 96, 26),
                    warn: Color32::from_rgb(246, 116, 0),
                    warn_bg: Color32::from_rgba_unmultiplied(246, 116, 0, 26),
                    err: Color32::from_rgb(218, 68, 83),
                    err_bg: Color32::from_rgba_unmultiplied(218, 68, 83, 26),
                    ro_badge_bg: Color32::from_rgb(227, 229, 231),
                    widget_hover_fill: Color32::from_rgba_unmultiplied(
                        accent.r(),
                        accent.g(),
                        accent.b(),
                        30,
                    ),
                    widget_hover_stroke: Color32::from_rgba_unmultiplied(
                        accent.r(),
                        accent.g(),
                        accent.b(),
                        220,
                    ),
                    widget_selected_stroke: Color32::from_rgba_unmultiplied(
                        accent_fill.r(),
                        accent_fill.g(),
                        accent_fill.b(),
                        235,
                    ),
                    page_shadow: Shadow {
                        offset: [0, 2],
                        blur: 10,
                        spread: 0,
                        color: Color32::from_black_alpha(40),
                    },
                }
            }
        }
    }
}

pub fn apply(ctx: &egui::Context, mode: ThemeMode) -> Palette {
    let p = Palette::for_mode(mode);
    let mut visuals = match mode {
        ThemeMode::Dark => egui::Visuals::dark(),
        ThemeMode::Light => egui::Visuals::light(),
    };
    let radius = CornerRadius::same(units::CORNER_RADIUS);
    visuals.panel_fill = p.panel_bg;
    visuals.window_fill = p.panel_bg;
    visuals.extreme_bg_color = p.view_bg;
    visuals.faint_bg_color = p.view_alt_bg;
    visuals.window_corner_radius = radius;
    visuals.menu_corner_radius = radius;
    // KDE HIG: overlaid dialogs/popups need a contrasting outline under dark schemes.
    visuals.window_stroke = Stroke::new(1.0_f32, p.dialog_stroke);
    visuals.window_shadow = Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: match mode {
            ThemeMode::Dark => Color32::from_black_alpha(125),
            ThemeMode::Light => Color32::from_black_alpha(45),
        },
    };
    visuals.popup_shadow = Shadow {
        offset: [0, 3],
        blur: 10,
        spread: 0,
        color: match mode {
            ThemeMode::Dark => Color32::from_black_alpha(115),
            ThemeMode::Light => Color32::from_black_alpha(38),
        },
    };
    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(2.0_f32, p.accent);
    visuals.hyperlink_color = p.link;
    visuals.override_text_color = Some(p.text_primary);

    // Breeze widgets: uniform Kirigami cornerRadius (5px), 1px borders, accent hover/focus
    visuals.widgets.noninteractive.bg_fill = p.panel_bg;
    visuals.widgets.noninteractive.weak_bg_fill = p.view_alt_bg;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.card_stroke);
    visuals.widgets.noninteractive.corner_radius = radius;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);

    visuals.widgets.inactive.bg_fill = p.card_bg;
    visuals.widgets.inactive.weak_bg_fill = p.card_bg;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.button_stroke);
    visuals.widgets.inactive.corner_radius = radius;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);

    visuals.widgets.hovered.bg_fill = match mode {
        ThemeMode::Dark => p.accent.lerp_to_gamma(p.card_bg, 0.84),
        ThemeMode::Light => p.accent.lerp_to_gamma(p.card_bg, 0.86),
    };
    visuals.widgets.hovered.weak_bg_fill = visuals.widgets.hovered.bg_fill;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.hovered.corner_radius = radius;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = p.accent_soft;
    visuals.widgets.active.weak_bg_fill = p.accent_soft;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.active.corner_radius = radius;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = p.accent_soft;
    visuals.widgets.open.weak_bg_fill = p.accent_soft;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, p.accent);
    visuals.widgets.open.corner_radius = radius;
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, p.text_primary);

    // KDE HIG spacing & typography (Kirigami Units + Noto Sans 10pt body)
    let mut style = (*ctx.style()).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(units::MEDIUM_SPACING, units::SMALL_SPACING);
    style.spacing.button_padding = egui::vec2(units::LARGE_SPACING, units::SMALL_SPACING);
    style.spacing.window_margin = Margin::same(units::LARGE_SPACING as i8);
    style.spacing.indent = units::GRID_UNIT - units::SMALL_SPACING;
    style.text_styles.insert(
        TextStyle::Heading,
        egui::FontId::new(15.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Body,
        egui::FontId::new(13.3, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Button,
        egui::FontId::new(13.0, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        egui::FontId::new(11.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        egui::FontId::new(12.5, egui::FontFamily::Monospace),
    );
    ctx.set_style(style);
    install_breeze_fonts(ctx);
    p
}

fn install_breeze_fonts(ctx: &egui::Context) {
    let key = egui::Id::new("mpmb-breeze-fonts-installed");
    let already_installed = ctx.data(|d| d.get_temp::<bool>(key).unwrap_or(false));
    if already_installed {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(key, true));

    let mut fonts = egui::FontDefinitions::default();
    let mut changed = false;

    // Prefer KDE Plasma's standard Noto Sans for Proportional UI text.
    let ui_sans_paths = [
        "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    ];
    for path in ui_sans_paths {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "breeze-noto-sans".to_owned(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                list.insert(0, "breeze-noto-sans".to_owned());
            }
            changed = true;
            break;
        }
    }

    // Prefer KDE Plasma's standard Hack / Noto Sans Mono for Monospace text.
    let ui_mono_paths = [
        "/usr/share/fonts/hack/Hack-Regular.ttf",
        "/usr/share/fonts/google-noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/truetype/hack/Hack-Regular.ttf",
    ];
    for path in ui_mono_paths {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "breeze-mono".to_owned(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                list.insert(0, "breeze-mono".to_owned());
            }
            changed = true;
            break;
        }
    }

    // Append installed system symbol/math fallback fonts so glyphs like ✓ (U+2713),
    // arrows, bullets, and Mathematical Alphanumerics never render as tofu squares.
    let candidates: &[(&str, &[&str])] = &[
        (
            "mpmb-symbols",
            &[
                "/usr/share/fonts/google-noto/NotoSansSymbols2-Regular.ttf",
                "/usr/share/fonts/google-noto/NotoSansSymbols-Regular.ttf",
                "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/adwaita-mono-fonts/AdwaitaMono-Regular.ttf",
                "/usr/share/fonts/gdouros-symbola/Symbola.ttf",
                "C:\\Windows\\Fonts\\seguisym.ttf",
            ],
        ),
        (
            "mpmb-math",
            &[
                "/usr/share/fonts/google-noto/NotoSansMath-Regular.ttf",
                "/usr/share/fonts/stix-fonts/STIXTwoMath-Regular.otf",
                "/usr/share/fonts/gdouros-symbola/Symbola.ttf",
                "C:\\Windows\\Fonts\\cambria.ttc",
            ],
        ),
    ];

    let mut added = Vec::new();
    for (name, paths) in candidates {
        for path in *paths {
            if let Ok(bytes) = std::fs::read(path) {
                fonts.font_data.insert(
                    (*name).to_owned(),
                    Arc::new(egui::FontData::from_owned(bytes)),
                );
                added.push((*name).to_owned());
                changed = true;
                break;
            }
        }
    }
    if !added.is_empty() {
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            if let Some(list) = fonts.families.get_mut(&family) {
                for name in &added {
                    list.push(name.clone());
                }
            }
        }
    }
    if changed {
        ctx.set_fonts(fonts);
    }
}

pub fn card_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.card_bg)
        .stroke(Stroke::new(1.0_f32, p.card_stroke))
        .corner_radius(CornerRadius::same(units::CORNER_RADIUS))
        .inner_margin(Margin::same(units::LARGE_SPACING as i8))
}

pub fn badge(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(units::MEDIUM_SPACING as i8, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).small().strong().color(fg));
        });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusKind {
    Ok,
    Error,
}

/// KDE HIG colorblind-safe status indicator: pairs distinct iconography (✓ / ⚠)
/// with semantic color so state is never conveyed by color alone.
pub fn status_indicator(ui: &mut egui::Ui, p: &Palette, kind: StatusKind) {
    let (glyph, color, tip) = match kind {
        StatusKind::Ok => ("✓", p.ok, "Ready"),
        StatusKind::Error => ("⚠", p.err, "Error"),
    };
    ui.label(egui::RichText::new(glyph).small().strong().color(color))
        .on_hover_text(tip);
}

pub fn status_dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

/// Compact Breeze-style stacked ▲/▼ chevron stepper (modeled after Qt/Breeze
/// `QSpinBox` + `org.kde.breeze/impl/SpinBoxIndicator.qml`) shared across
/// dialogs and the Combat Dashboard so every increment/decrement control looks
/// consistent without consuming horizontal layout budget.
pub fn spin_stepper(ui: &mut egui::Ui, can_dec: bool, can_inc: bool, focusable: bool) -> i64 {
    let mut delta = 0_i64;
    let focus_color = ui.visuals().selection.stroke.color;
    let sep_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let sense = if focusable {
        egui::Sense::click()
    } else {
        egui::Sense::CLICK
    };
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        ui.vertical(|ui| {
            let btn_size = egui::vec2(15.0, 11.0);
            for (step, up, enabled, tip, radius) in [
                (
                    1_i64,
                    true,
                    can_inc,
                    "Increase value",
                    egui::CornerRadius {
                        nw: 0,
                        ne: 3,
                        sw: 0,
                        se: 0,
                    },
                ),
                (
                    -1_i64,
                    false,
                    can_dec,
                    "Decrease value",
                    egui::CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: 0,
                        se: 3,
                    },
                ),
            ] {
                ui.add_enabled_ui(enabled, |ui| {
                    let (rect, resp) = ui.allocate_exact_size(btn_size, sense);
                    if ui.is_rect_visible(rect) {
                        let visuals = ui.style().interact(&resp);
                        let active_or_hovered = enabled
                            && (resp.hovered()
                                || resp.has_focus()
                                || resp.is_pointer_button_down_on());
                        let fill = if active_or_hovered {
                            visuals.bg_fill
                        } else {
                            Color32::TRANSPARENT
                        };
                        let stroke = if active_or_hovered {
                            egui::Stroke::new(1.0_f32, focus_color)
                        } else {
                            egui::Stroke::NONE
                        };
                        ui.painter()
                            .rect(rect, radius, fill, stroke, egui::StrokeKind::Inside);
                        // Breeze SpinBoxIndicator 1px left separator that highlights on hover/press.
                        ui.painter().line_segment(
                            [
                                egui::pos2(rect.left() + 0.5, rect.top() + 1.5),
                                egui::pos2(rect.left() + 0.5, rect.bottom() - 1.5),
                            ],
                            egui::Stroke::new(
                                1.0_f32,
                                if active_or_hovered {
                                    focus_color
                                } else {
                                    sep_color
                                },
                            ),
                        );
                        // Breeze open-stroke chevron (arrow-up / arrow-down).
                        let c = rect.center();
                        let dx = 3.0;
                        let dy = 1.6;
                        let chevron_color = if active_or_hovered {
                            focus_color
                        } else {
                            visuals.fg_stroke.color
                        };
                        let chevron_stroke = egui::Stroke::new(1.35_f32, chevron_color);
                        let pts = if up {
                            vec![
                                egui::pos2(c.x - dx, c.y + dy),
                                egui::pos2(c.x, c.y - dy),
                                egui::pos2(c.x + dx, c.y + dy),
                            ]
                        } else {
                            vec![
                                egui::pos2(c.x - dx, c.y - dy),
                                egui::pos2(c.x, c.y + dy),
                                egui::pos2(c.x + dx, c.y - dy),
                            ]
                        };
                        ui.painter().add(egui::Shape::line(pts, chevron_stroke));
                    }
                    if resp.on_hover_text(tip).clicked() {
                        delta += step;
                    }
                });
            }
        });
    });
    delta
}

pub fn status_pill(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(units::MEDIUM_SPACING as i8, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = units::SMALL_SPACING;
                status_dot(ui, fg);
                ui.label(egui::RichText::new(text).small().strong().color(fg));
            });
        });
}

/// Draw a high-contrast 2px outer focus ring when a control has keyboard focus
/// (KDE HIG: active keyboard focus must be unmistakably distinct from selected/resting state).
pub fn paint_focus_ring(ui: &egui::Ui, resp: &egui::Response, p: &Palette) {
    if resp.has_focus() {
        ui.painter().rect_stroke(
            resp.rect.expand(2.0),
            CornerRadius::same(units::CORNER_RADIUS + 2),
            Stroke::new(2.0_f32, p.text_primary),
            egui::StrokeKind::Outside,
        );
    }
}

/// Breeze-styled selectable toggle button whose keyboard focus ring stays distinct
/// even when `selected` is true.
pub fn selectable_button(
    ui: &mut egui::Ui,
    p: &Palette,
    selected: bool,
    label: &str,
) -> egui::Response {
    let resp = ui.selectable_label(selected, label);
    paint_focus_ring(ui, &resp, p);
    resp
}

/// Breeze-styled primary action button (`#1e5774` + `#3daee9` outline in Breeze Dark,
/// `#2473a8` + `#ffffff` in Breeze Light for AA/AAA contrast).
pub fn accent_button(ui: &mut egui::Ui, p: &Palette, label: &str) -> egui::Response {
    let resp = ui.add(
        egui::Button::new(egui::RichText::new(label).strong().color(p.accent_text))
            .fill(p.accent_fill)
            .stroke(Stroke::new(1.0_f32, p.accent))
            .corner_radius(CornerRadius::same(units::CORNER_RADIUS)),
    );
    paint_focus_ring(ui, &resp, p);
    resp
}

/// Breeze-styled secondary action button (`QPushButton` with Breeze inactive/hover/active
/// visuals from `theme::apply`, plus a high-contrast keyboard focus ring on Tab).
pub fn secondary_button(ui: &mut egui::Ui, p: &Palette, label: &str) -> egui::Response {
    let resp = ui
        .scope(|ui| {
            ui.visuals_mut().button_frame = true;
            ui.button(egui::RichText::new(label).color(p.text_primary))
        })
        .inner;
    if resp.has_focus() {
        ui.painter().rect_stroke(
            resp.rect,
            CornerRadius::same(units::CORNER_RADIUS),
            Stroke::new(1.5_f32, p.accent),
            egui::StrokeKind::Inside,
        );
    }
    paint_focus_ring(ui, &resp, p);
    resp
}

/// Breeze-styled destructive action button (KDE HIG: red is reserved for destructive actions
/// such as Discard / Close without saving).
pub fn destructive_button(ui: &mut egui::Ui, p: &Palette, label: &str) -> egui::Response {
    let resp = ui.add(
        egui::Button::new(egui::RichText::new(label).strong().color(p.text_primary))
            .fill(p.err_bg)
            .stroke(Stroke::new(1.0_f32, p.err))
            .corner_radius(CornerRadius::same(units::CORNER_RADIUS)),
    );
    paint_focus_ring(ui, &resp, p);
    resp
}

// Bookmark colors come from the PDF. Compare linear sRGB luminance against
// the actual sidebar surface, preserving colors that already have enough contrast.
fn contrast(a: Color32, b: Color32) -> f32 {
    fn luminance(color: Color32) -> f32 {
        let rgb = egui::Rgba::from(color);
        0.2126 * rgb.r() + 0.7152 * rgb.g() + 0.0722 * rgb.b()
    }
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

pub fn bookmark_color(background: Color32, color: Color32) -> Color32 {
    if contrast(background, color) >= 4.5 {
        return color;
    }
    let target = if contrast(background, Color32::WHITE) > contrast(background, Color32::BLACK) {
        Color32::WHITE
    } else {
        Color32::BLACK
    };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..8 {
        let mid = (low + high) / 2.;
        if contrast(background, color.lerp_to_gamma(target, mid)) >= 4.5 {
            high = mid;
        } else {
            low = mid;
        }
    }
    color.lerp_to_gamma(target, high)
}

#[test]
fn bookmark_hues_remain_visible_in_both_themes() {
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let bg = Palette::for_mode(mode).panel_bg;
        for color in [
            Color32::BLUE,
            Color32::RED,
            Color32::YELLOW,
            Color32::WHITE,
            Color32::BLACK,
            Color32::GREEN,
        ] {
            let adjusted = bookmark_color(bg, color);
            assert!(contrast(bg, adjusted) >= 4.5, "{mode:?} {color:?}");
            if contrast(bg, color) >= 4.5 {
                assert_eq!(adjusted, color);
            }
        }
    }
}

#[test]
fn breeze_accent_button_meets_wcag_aa_contrast() {
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let p = Palette::from_accent(mode, None);
        assert!(
            contrast(p.accent_fill, p.accent_text) >= 4.5,
            "accent button contrast too low in {mode:?}"
        );
        assert!(
            contrast(p.panel_bg, p.text_primary) >= 7.0,
            "primary text contrast too low in {mode:?}"
        );
    }
}

#[test]
fn kdeglobals_accent_color_parses_and_derives_aa_fill() {
    let sample = "[Colors:Window]\nBackgroundNormal=32,35,38\n[General]\nAccentColor=233,61,88\n";
    let parsed = parse_kde_accent_from_ini(sample).expect("parse AccentColor");
    assert_eq!(parsed, Color32::from_rgb(233, 61, 88));
    assert!(parse_kde_accent_from_ini("[General]\nName=BreezeDark\n").is_none());
    let dark_fill = derive_accent_fill(parsed, Color32::from_rgb(252, 252, 252), true);
    assert!(contrast(dark_fill, Color32::from_rgb(252, 252, 252)) >= 4.5);
    let light_fill = derive_accent_fill(parsed, Color32::WHITE, false);
    assert!(contrast(light_fill, Color32::WHITE) >= 4.5);
}
