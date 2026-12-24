use eframe::egui::{self, Color32, CornerRadius, Margin, Shadow, Stroke, TextStyle};
use std::sync::Arc;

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

/// KDE Plasma Breeze Dark / Breeze Light color palette, matching
/// `/usr/share/color-schemes/BreezeDark.colors` and `BreezeLight.colors`.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub canvas_bg: Color32,
    pub panel_bg: Color32,
    pub toolbar_bg: Color32,
    pub card_bg: Color32,
    pub card_stroke: Color32,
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
    pub widget_selected_fill: Color32,
    pub widget_selected_stroke: Color32,
    pub page_shadow: Shadow,
}

impl Palette {
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            // KDE Breeze Dark (BreezeDark.colors)
            ThemeMode::Dark => Self {
                canvas_bg: Color32::from_rgb(27, 30, 32), // #1b1e20 recessed Okular-style canvas
                panel_bg: Color32::from_rgb(32, 35, 38), // #202326 [Colors:Window] BackgroundNormal
                toolbar_bg: Color32::from_rgb(41, 44, 48), // #292c30 [Colors:Header] BackgroundNormal
                card_bg: Color32::from_rgb(41, 44, 48), // #292c30 [Colors:Button] BackgroundNormal
                card_stroke: Color32::from_rgb(58, 63, 69), // #3a3f45 Breeze hairline separator
                button_stroke: Color32::from_rgb(75, 81, 88), // #4b5158 Breeze button outline
                view_bg: Color32::from_rgb(20, 22, 24), // #141618 [Colors:View] BackgroundNormal
                view_alt_bg: Color32::from_rgb(29, 31, 34), // #1d1f22 [Colors:View] BackgroundAlternate
                accent: Color32::from_rgb(61, 174, 233), // #3daee9 Breeze Blue (DecorationFocus/Hover)
                accent_fill: Color32::from_rgb(30, 87, 116), // #1e5774 [Colors:Button] BackgroundAlternate
                accent_text: Color32::from_rgb(252, 252, 252), // #fcfcfc [Colors:Selection] ForegroundNormal
                accent_soft: Color32::from_rgb(30, 87, 116), // #1e5774 [Colors:Selection] BackgroundAlternate
                link: Color32::from_rgb(29, 153, 243),       // #1d99f3 ForegroundLink
                text_primary: Color32::from_rgb(252, 252, 252), // #fcfcfc ForegroundNormal
                text_secondary: Color32::from_rgb(161, 169, 177), // #a1a9b1 ForegroundInactive
                text_muted: Color32::from_rgb(127, 140, 141), // #7f8c8d muted Breeze neutral
                ok: Color32::from_rgb(39, 174, 96),          // #27ae60 ForegroundPositive
                ok_bg: Color32::from_rgba_unmultiplied(39, 174, 96, 32),
                warn: Color32::from_rgb(246, 116, 0), // #f67400 ForegroundNeutral
                warn_bg: Color32::from_rgba_unmultiplied(246, 116, 0, 34),
                err: Color32::from_rgb(218, 68, 83), // #da4453 ForegroundNegative
                err_bg: Color32::from_rgba_unmultiplied(218, 68, 83, 34),
                ro_badge_bg: Color32::from_rgb(47, 51, 56),
                widget_hover_fill: Color32::from_rgba_unmultiplied(61, 174, 233, 34),
                widget_hover_stroke: Color32::from_rgba_unmultiplied(61, 174, 233, 220),
                widget_selected_fill: Color32::from_rgba_unmultiplied(61, 174, 233, 52),
                widget_selected_stroke: Color32::from_rgba_unmultiplied(61, 174, 233, 240),
                page_shadow: Shadow {
                    offset: [0, 3],
                    blur: 12,
                    spread: 0,
                    color: Color32::from_black_alpha(105),
                },
            },
            // KDE Breeze Light (BreezeLight.colors)
            ThemeMode::Light => Self {
                canvas_bg: Color32::from_rgb(223, 225, 227), // #dfe1e3 recessed canvas
                panel_bg: Color32::from_rgb(239, 240, 241), // #eff0f1 [Colors:Window] BackgroundNormal
                toolbar_bg: Color32::from_rgb(222, 224, 226), // #dee0e2 [Colors:Header] BackgroundNormal
                card_bg: Color32::from_rgb(252, 252, 252), // #fcfcfc [Colors:Button] BackgroundNormal
                card_stroke: Color32::from_rgb(189, 195, 199), // #bdc3c7 Breeze Light hairline
                button_stroke: Color32::from_rgb(176, 182, 187),
                view_bg: Color32::from_rgb(255, 255, 255), // #ffffff [Colors:View] BackgroundNormal
                view_alt_bg: Color32::from_rgb(247, 247, 247), // #f7f7f7 [Colors:View] BackgroundAlternate
                accent: Color32::from_rgb(61, 174, 233),       // #3daee9 Breeze Blue
                accent_fill: Color32::from_rgb(36, 115, 168), // #2473a8 AA-contrast Breeze Blue primary action
                accent_text: Color32::from_rgb(255, 255, 255),
                accent_soft: Color32::from_rgb(163, 212, 250), // #a3d4fa [Colors:Selection] BackgroundAlternate
                link: Color32::from_rgb(41, 128, 185),         // #2980b9 ForegroundLink
                text_primary: Color32::from_rgb(35, 38, 41),   // #232629 ForegroundNormal
                text_secondary: Color32::from_rgb(112, 125, 138), // #707d8a ForegroundInactive
                text_muted: Color32::from_rgb(127, 140, 141),
                ok: Color32::from_rgb(39, 174, 96),
                ok_bg: Color32::from_rgba_unmultiplied(39, 174, 96, 26),
                warn: Color32::from_rgb(246, 116, 0),
                warn_bg: Color32::from_rgba_unmultiplied(246, 116, 0, 26),
                err: Color32::from_rgb(218, 68, 83),
                err_bg: Color32::from_rgba_unmultiplied(218, 68, 83, 26),
                ro_badge_bg: Color32::from_rgb(227, 229, 231),
                widget_hover_fill: Color32::from_rgba_unmultiplied(61, 174, 233, 30),
                widget_hover_stroke: Color32::from_rgba_unmultiplied(61, 174, 233, 220),
                widget_selected_fill: Color32::from_rgba_unmultiplied(41, 128, 185, 32),
                widget_selected_stroke: Color32::from_rgba_unmultiplied(41, 128, 185, 235),
                page_shadow: Shadow {
                    offset: [0, 2],
                    blur: 10,
                    spread: 0,
                    color: Color32::from_black_alpha(40),
                },
            },
        }
    }
}

pub fn apply(ctx: &egui::Context, mode: ThemeMode) -> Palette {
    let p = Palette::for_mode(mode);
    let mut visuals = match mode {
        ThemeMode::Dark => egui::Visuals::dark(),
        ThemeMode::Light => egui::Visuals::light(),
    };
    visuals.panel_fill = p.panel_bg;
    visuals.window_fill = p.panel_bg;
    visuals.extreme_bg_color = p.view_bg;
    visuals.faint_bg_color = p.view_alt_bg;
    visuals.window_corner_radius = CornerRadius::same(5);
    visuals.menu_corner_radius = CornerRadius::same(5);
    visuals.window_stroke = Stroke::new(1.0_f32, p.card_stroke);
    visuals.window_shadow = Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: match mode {
            ThemeMode::Dark => Color32::from_black_alpha(120),
            ThemeMode::Light => Color32::from_black_alpha(45),
        },
    };
    visuals.popup_shadow = Shadow {
        offset: [0, 3],
        blur: 10,
        spread: 0,
        color: match mode {
            ThemeMode::Dark => Color32::from_black_alpha(110),
            ThemeMode::Light => Color32::from_black_alpha(38),
        },
    };
    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0_f32, p.accent);
    visuals.hyperlink_color = p.link;
    visuals.override_text_color = Some(p.text_primary);

    // Breeze widgets: crisp 4px radius, 1px hairline borders, Breeze Blue hover/focus
    let radius = CornerRadius::same(4);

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
        ThemeMode::Dark => Color32::from_rgb(46, 55, 63),
        ThemeMode::Light => Color32::from_rgb(230, 243, 252),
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

    // KDE HIG spacing & typography (Noto Sans 10pt body, 4/6/8px grid)
    let mut style = (*ctx.style()).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(6.0, 6.0);
    style.spacing.button_padding = egui::vec2(8.0, 4.0);
    style.spacing.window_margin = Margin::same(10);
    style.spacing.indent = 14.0;
    style.text_styles.insert(
        TextStyle::Heading,
        egui::FontId::new(15.5, egui::FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Body,
        egui::FontId::new(13.0, egui::FontFamily::Proportional),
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
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(8))
}

pub fn badge(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).small().strong().color(fg));
        });
}

pub fn status_dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

pub fn status_pill(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                status_dot(ui, fg);
                ui.label(egui::RichText::new(text).small().strong().color(fg));
            });
        });
}

/// Breeze-styled primary action button (`#1e5774` + `#3daee9` outline in Breeze Dark,
/// `#2980b9` + `#ffffff` in Breeze Light for AA/AAA contrast).
pub fn accent_button(ui: &mut egui::Ui, p: &Palette, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).strong().color(p.accent_text))
            .fill(p.accent_fill)
            .stroke(Stroke::new(1.0_f32, p.accent))
            .corner_radius(CornerRadius::same(4)),
    )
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
        let p = Palette::for_mode(mode);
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
