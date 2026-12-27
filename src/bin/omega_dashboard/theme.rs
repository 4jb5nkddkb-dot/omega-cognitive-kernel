//! Modern dark design tokens, font setup, and reusable UI primitives for `omega-dashboard`.

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke};

pub(crate) const BG_BASE: Color32 = Color32::from_rgb(13, 16, 23);
pub(crate) const BG_SIDEBAR: Color32 = Color32::from_rgb(18, 22, 31);
pub(crate) const BG_CARD: Color32 = Color32::from_rgb(23, 28, 39);
pub(crate) const BG_CARD_ALT: Color32 = Color32::from_rgb(29, 35, 49);
pub(crate) const BORDER_SUBTLE: Color32 = Color32::from_rgb(43, 51, 68);

pub(crate) const TEXT_PRIMARY: Color32 = Color32::from_rgb(234, 239, 248);
pub(crate) const TEXT_MUTED: Color32 = Color32::from_rgb(142, 154, 176);

pub(crate) const ACCENT_BLUE: Color32 = Color32::from_rgb(96, 165, 250);
pub(crate) const ACCENT_CYAN: Color32 = Color32::from_rgb(56, 211, 200);
pub(crate) const ACCENT_GREEN: Color32 = Color32::from_rgb(74, 222, 128);
pub(crate) const ACCENT_AMBER: Color32 = Color32::from_rgb(251, 191, 36);
pub(crate) const ACCENT_RED: Color32 = Color32::from_rgb(248, 113, 113);
pub(crate) const ACCENT_PURPLE: Color32 = Color32::from_rgb(192, 132, 252);

pub(crate) fn apply_studio_theme(ctx: &egui::Context) {
    setup_cjk_fonts(ctx);

    let mut visuals = egui::Visuals::dark();
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.panel_fill = BG_BASE;
    visuals.window_fill = BG_CARD;
    visuals.extreme_bg_color = Color32::from_rgb(11, 14, 20);
    visuals.faint_bg_color = BG_CARD_ALT;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.bg_fill = BG_CARD_ALT;
    visuals.widgets.inactive.weak_bg_fill = BG_CARD_ALT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(38, 46, 64);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT_BLUE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
    visuals.widgets.active.bg_fill = Color32::from_rgb(46, 58, 82);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);
    visuals.selection.bg_fill = Color32::from_rgb(37, 68, 120);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT_BLUE);
    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.indent = 16.0;
    ctx.set_style_of(egui::Theme::Dark, style);
}

fn setup_cjk_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyhbd.ttc",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        r"C:\Windows\Fonts\msjh.ttc",
        r"C:\Windows\Fonts\seguiemj.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
        "/System/Library/Fonts/PingFang.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
    ];
    let mut loaded = false;
    for path in candidates {
        if let Ok(data) = std::fs::read(path) {
            let name = if path.contains("seguiemj") || path.contains("segoeui") {
                "emoji_font"
            } else {
                "cjk_font"
            };
            fonts
                .font_data
                .insert(name.to_owned(), egui::FontData::from_owned(data).into());
            if name == "cjk_font" {
                fonts
                    .families
                    .entry(egui::FontFamily::Proportional)
                    .or_default()
                    .insert(0, "cjk_font".to_owned());
                fonts
                    .families
                    .entry(egui::FontFamily::Monospace)
                    .or_default()
                    .insert(0, "cjk_font".to_owned());
                loaded = true;
            } else {
                fonts
                    .families
                    .entry(egui::FontFamily::Proportional)
                    .or_default()
                    .push("emoji_font".to_owned());
            }
        }
    }
    if loaded {
        ctx.set_fonts(fonts);
    }
}

pub(crate) fn card_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
}

pub(crate) fn section_header(ui: &mut egui::Ui, title: &str, subtitle: &str) {
    ui.label(RichText::new(title).size(20.0).strong().color(TEXT_PRIMARY));
    if !subtitle.is_empty() {
        ui.label(RichText::new(subtitle).size(12.5).color(TEXT_MUTED));
    }
    ui.add_space(6.0);
}

pub(crate) fn metric_card(ui: &mut egui::Ui, title: &str, value: &str, accent: Color32) {
    egui::Frame::NONE
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_min_width(118.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(11.5).color(TEXT_MUTED));
                ui.add_space(2.0);
                ui.label(RichText::new(value).size(18.0).strong().color(accent));
            });
        });
}

pub(crate) fn pill_badge(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, fg.linear_multiply(0.45)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).strong().color(fg));
        });
}
