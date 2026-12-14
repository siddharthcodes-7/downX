use crate::models::{ChunkState, DownloadKind};
use eframe::egui::{
    self, pos2, vec2, Color32, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin,
    Pos2, Rect, Response, RichText, Rounding, Sense, Stroke, TextStyle, Ui, Visuals,
};

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    let pr = ((r as u16 * a as u16 + 127) / 255) as u8;
    let pg = ((g as u16 * a as u16 + 127) / 255) as u8;
    let pb = ((b as u16 * a as u16 + 127) / 255) as u8;
    Color32::from_rgba_premultiplied(pr, pg, pb, a)
}

/// Meowsic AMOLED Obsidian + Liquid Glass Palette for downX v2.
pub struct MeowsicPalette;

impl MeowsicPalette {
    // Backgrounds & Flat Surfaces
    pub const CANVAS_AMOLED: Color32 = Color32::from_rgb(0, 0, 0);          // #000000
    pub const SURFACE_BASE: Color32 = Color32::from_rgb(10, 10, 12);        // #0A0A0C
    pub const SURFACE_CARD: Color32 = Color32::from_rgb(22, 22, 24);        // #161618
    pub const SURFACE_CARD_HOVER: Color32 = Color32::from_rgb(30, 30, 34);  // #1E1E22
    pub const CARD_SELECTED_BG: Color32 = Color32::from_rgb(40, 20, 25);    // #161618 + 8% #FA243C
    pub const SURFACE_ELEVATED: Color32 = Color32::from_rgb(28, 28, 30);    // #1C1C1E
    pub const SURFACE_HOVER: Color32 = Color32::from_rgb(36, 36, 40);       // #242428
    pub const SURFACE_PRESSED: Color32 = Color32::from_rgb(44, 44, 48);     // #2C2C30
    pub const INNER_WELL: Color32 = Color32::from_rgb(15, 15, 18);          // #0F0F12
    pub const SEARCH_BG: Color32 = Color32::from_rgb(20, 20, 22);           // #141416
    pub const TILE_YOUTUBE_BG: Color32 = Color32::from_rgb(42, 16, 22);
    pub const TILE_TORRENT_BG: Color32 = Color32::from_rgb(16, 40, 26);
    pub const TILE_HTTP_BG: Color32 = Color32::from_rgb(16, 30, 48);

    // Liquid Glass Surfaces & Hairline Rims
    pub const GLASS_FILL: Color32 = rgba(28, 28, 30, 224);
    pub const GLASS_MODAL: Color32 = Color32::from_rgb(24, 24, 27);         // #18181B
    pub const GLASS_RIM: Color32 = rgba(255, 255, 255, 46);      // 18%
    pub const GLASS_RIM_SOFT: Color32 = rgba(255, 255, 255, 41); // 16%
    pub const GLASS_CAPSULE_ACTIVE: Color32 = rgba(255, 255, 255, 31); // 12%

    // Signature Apple Red Accent & Semantic Status
    pub const APPLE_RED: Color32 = Color32::from_rgb(250, 36, 60);          // #FA243C
    pub const APPLE_RED_HOVER: Color32 = Color32::from_rgb(255, 56, 80);    // #FF3850
    pub const APPLE_RED_PRESSED: Color32 = Color32::from_rgb(217, 27, 49);  // #D91B31
    pub const APPLE_RED_TINT: Color32 = rgba(250, 36, 60, 38);   // 15%
    pub const APPLE_RED_BORDER: Color32 = rgba(250, 36, 60, 89); // 35%

    pub const SUCCESS_GREEN: Color32 = Color32::from_rgb(48, 209, 88);      // #30D158
    pub const WARNING_AMBER: Color32 = Color32::from_rgb(255, 159, 10);     // #FF9F0A
    pub const ERROR_RED: Color32 = Color32::from_rgb(255, 69, 58);          // #FF453A
    pub const INFO_BLUE: Color32 = Color32::from_rgb(10, 132, 255);         // #0A84FF

    // Typography & Dividers
    pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(255, 255, 255);     // #FFFFFF
    pub const ICON_IDLE: Color32 = rgba(255, 255, 255, 240); // 94%
    pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(161, 161, 170);   // #A1A1AA
    pub const TEXT_MUTED: Color32 = Color32::from_rgb(110, 110, 115);       // #6E6E73
    pub const DIVIDER: Color32 = rgba(255, 255, 255, 20);        // 8%
    pub const PROGRESS_TRACK: Color32 = rgba(255, 255, 255, 26); // 10%
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorIcon {
    Play,
    Pause,
    Folder,
    Delete,
    Settings,
}

/// Apply Meowsic's AMOLED Obsidian + Liquid Glass theme globally to egui 0.29.
pub fn apply_meowsic_theme(ctx: &egui::Context) {
    install_windows_fonts(ctx);

    let mut visuals = Visuals::dark();

    visuals.dark_mode = true;
    visuals.panel_fill = MeowsicPalette::CANVAS_AMOLED;
    visuals.window_fill = MeowsicPalette::GLASS_MODAL;
    visuals.extreme_bg_color = MeowsicPalette::INNER_WELL;
    visuals.faint_bg_color = MeowsicPalette::SURFACE_CARD;
    visuals.code_bg_color = MeowsicPalette::SURFACE_BASE;

    visuals.window_rounding = Rounding::same(24.0);
    visuals.menu_rounding = Rounding::same(16.0);
    visuals.window_stroke = Stroke::new(1.0_f32, MeowsicPalette::GLASS_RIM_SOFT);
    visuals.popup_shadow = egui::epaint::Shadow::NONE;
    visuals.window_shadow = egui::epaint::Shadow {
        offset: vec2(0.0, 12.0),
        blur: 28.0,
        spread: 0.0,
        color: Color32::from_black_alpha(190),
    };

    visuals.selection.bg_fill = MeowsicPalette::APPLE_RED_TINT;
    visuals.selection.stroke = Stroke::new(1.2_f32, MeowsicPalette::APPLE_RED);

    visuals.widgets.noninteractive.bg_fill = MeowsicPalette::SURFACE_CARD;
    visuals.widgets.noninteractive.weak_bg_fill = MeowsicPalette::SURFACE_CARD;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, MeowsicPalette::TEXT_PRIMARY);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, MeowsicPalette::DIVIDER);
    visuals.widgets.noninteractive.rounding = Rounding::same(12.0);

    visuals.widgets.inactive.bg_fill = MeowsicPalette::GLASS_FILL;
    visuals.widgets.inactive.weak_bg_fill = MeowsicPalette::GLASS_FILL;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, MeowsicPalette::ICON_IDLE);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, MeowsicPalette::GLASS_RIM_SOFT);
    visuals.widgets.inactive.rounding = Rounding::same(20.0);

    visuals.widgets.hovered.bg_fill = MeowsicPalette::SURFACE_HOVER;
    visuals.widgets.hovered.weak_bg_fill = MeowsicPalette::SURFACE_HOVER;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, MeowsicPalette::TEXT_PRIMARY);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_white_alpha(58));
    visuals.widgets.hovered.rounding = Rounding::same(20.0);

    visuals.widgets.active.bg_fill = MeowsicPalette::SURFACE_PRESSED;
    visuals.widgets.active.weak_bg_fill = MeowsicPalette::SURFACE_PRESSED;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, MeowsicPalette::TEXT_PRIMARY);
    visuals.widgets.active.bg_stroke = Stroke::new(1.4_f32, MeowsicPalette::APPLE_RED);
    visuals.widgets.active.rounding = Rounding::same(20.0);

    visuals.widgets.open.bg_fill = MeowsicPalette::SURFACE_ELEVATED;
    visuals.widgets.open.weak_bg_fill = MeowsicPalette::SURFACE_ELEVATED;
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, MeowsicPalette::TEXT_PRIMARY);
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, MeowsicPalette::GLASS_RIM);
    visuals.widgets.open.rounding = Rounding::same(16.0);

    visuals.hyperlink_color = MeowsicPalette::APPLE_RED;
    visuals.warn_fg_color = MeowsicPalette::WARNING_AMBER;
    visuals.error_fg_color = MeowsicPalette::ERROR_RED;

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = vec2(8.0, 8.0);
    style.spacing.button_padding = vec2(16.0, 8.0);
    style.spacing.window_margin = Margin::same(22.0);
    style.text_styles.insert(TextStyle::Heading, FontId::proportional(20.0));
    style.text_styles.insert(TextStyle::Body, FontId::proportional(13.5));
    style.text_styles.insert(TextStyle::Button, FontId::proportional(13.5));
    style.text_styles.insert(TextStyle::Small, FontId::proportional(11.5));
    style.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.0));
    ctx.set_style(style);
}

/// Flat Meowsic card container (#161618 rest, #1E1E22 hover, 8% red tint if selected).
pub fn meowsic_card_frame(hovered: bool, selected: bool) -> Frame {
    let (fill, border) = if selected {
        (MeowsicPalette::CARD_SELECTED_BG, MeowsicPalette::APPLE_RED_BORDER)
    } else if hovered {
        (
            MeowsicPalette::SURFACE_CARD_HOVER,
            Color32::from_white_alpha(26),
        )
    } else {
        (MeowsicPalette::SURFACE_CARD, Color32::from_white_alpha(12))
    };

    Frame::none()
        .fill(fill)
        .rounding(Rounding::same(16.0))
        .inner_margin(Margin::symmetric(16.0, 12.0))
        .stroke(Stroke::new(1.0_f32, border))
}

/// Floating Liquid Glass pill bar container (#1C1C1E @ 88% + 1px white hairline rim).
pub fn meowsic_glass_pill_frame() -> Frame {
    Frame::none()
        .fill(MeowsicPalette::GLASS_FILL)
        .rounding(Rounding::same(255.0))
        .inner_margin(Margin::symmetric(6.0, 5.0))
        .stroke(Stroke::new(1.0_f32, MeowsicPalette::GLASS_RIM))
}

fn load_first_font(paths: &[&str]) -> Option<Vec<u8>> {
    paths.iter().find_map(|p| std::fs::read(p).ok())
}

fn install_windows_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut loaded_any = false;

    if let Some(bytes) = load_first_font(&[
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
    ]) {
        fonts
            .font_data
            .insert("win_ui".to_owned(), FontData::from_owned(bytes));
        if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
            family.insert(0, "win_ui".to_owned());
        }
        loaded_any = true;
    }

    if let Some(bytes) = load_first_font(&[
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
    ]) {
        fonts
            .font_data
            .insert("win_mono".to_owned(), FontData::from_owned(bytes));
        if let Some(family) = fonts.families.get_mut(&FontFamily::Monospace) {
            family.insert(0, "win_mono".to_owned());
        }
        loaded_any = true;
    }

    if loaded_any {
        ctx.set_fonts(fonts);
    }
}

/// Modal container (#18181B, 24px corners, 1px hairline rim, 22px inner padding).
pub fn meowsic_modal_frame() -> Frame {
    Frame::none()
        .fill(MeowsicPalette::GLASS_MODAL)
        .rounding(Rounding::same(24.0))
        .inner_margin(Margin::same(22.0))
        .stroke(Stroke::new(1.0_f32, MeowsicPalette::GLASS_RIM_SOFT))
}

/// Inner dark preview well (#0F0F12, 10px corners).
pub fn meowsic_well_frame() -> Frame {
    Frame::none()
        .fill(MeowsicPalette::INNER_WELL)
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::same(12.0))
        .stroke(Stroke::new(1.0_f32, MeowsicPalette::DIVIDER))
}

/// Signature Apple Red full-pill primary CTA button (+ Add URL, Download, Save).
pub fn primary_pill_button(ui: &mut Ui, text: &str) -> Response {
    let btn = egui::Button::new(
        RichText::new(text)
            .color(MeowsicPalette::TEXT_PRIMARY)
            .size(13.5)
            .strong(),
    )
    .fill(MeowsicPalette::APPLE_RED)
    .stroke(Stroke::NONE)
    .rounding(Rounding::same(255.0))
    .min_size(vec2(0.0, 36.0));
    ui.add(btn)
}

/// Frosted Liquid Glass secondary pill button (+ Torrent, Add Paused, Browse).
pub fn glass_pill_button(ui: &mut Ui, text: &str) -> Response {
    let btn = egui::Button::new(
        RichText::new(text)
            .color(MeowsicPalette::ICON_IDLE)
            .size(13.0),
    )
    .fill(MeowsicPalette::GLASS_FILL)
    .stroke(Stroke::new(1.0_f32, MeowsicPalette::GLASS_RIM_SOFT))
    .rounding(Rounding::same(255.0))
    .min_size(vec2(0.0, 36.0));
    ui.add(btn)
}

/// Ghost cancel/secondary text button in #A1A1AA.
pub fn ghost_pill_button(ui: &mut Ui, text: &str) -> Response {
    let btn = egui::Button::new(
        RichText::new(text)
            .color(MeowsicPalette::TEXT_SECONDARY)
            .size(13.0),
    )
    .fill(Color32::TRANSPARENT)
    .stroke(Stroke::NONE)
    .rounding(Rounding::same(255.0))
    .min_size(vec2(0.0, 36.0));
    ui.add(btn)
}

/// Compact pill button for telemetry strip, inline Retry, and bottom status cap selector.
pub fn compact_pill_button(
    ui: &mut Ui,
    text: &str,
    height: f32,
    accent: Option<Color32>,
) -> Response {
    let (fill, border, fg) = match accent {
        Some(c) => (
            Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 32),
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 110)),
            c,
        ),
        None => (
            MeowsicPalette::GLASS_FILL,
            Stroke::new(1.0_f32, MeowsicPalette::GLASS_RIM_SOFT),
            MeowsicPalette::ICON_IDLE,
        ),
    };

    let btn = egui::Button::new(RichText::new(text).color(fg).size(11.5).strong())
        .fill(fill)
        .stroke(border)
        .rounding(Rounding::same(255.0))
        .min_size(vec2(0.0, height));
    ui.add(btn)
}

/// 42x42 rounded source tile with crisp painted vector icon per DownloadKind.
pub fn paint_source_tile(ui: &mut Ui, kind: &DownloadKind) {
    let (rect, _resp) = ui.allocate_exact_size(vec2(42.0, 42.0), Sense::hover());
    let (bg, border, fg) = match kind {
        DownloadKind::YouTube { .. } => (
            MeowsicPalette::TILE_YOUTUBE_BG,
            rgba(250, 36, 60, 72),
            MeowsicPalette::APPLE_RED,
        ),
        DownloadKind::Torrent { .. } => (
            MeowsicPalette::TILE_TORRENT_BG,
            rgba(48, 209, 88, 72),
            MeowsicPalette::SUCCESS_GREEN,
        ),
        DownloadKind::Http => (
            MeowsicPalette::TILE_HTTP_BG,
            rgba(10, 132, 255, 72),
            MeowsicPalette::INFO_BLUE,
        ),
    };

    let painter = ui.painter();
    painter.rect_filled(rect, Rounding::same(12.0), bg);
    painter.rect_stroke(rect, Rounding::same(12.0), Stroke::new(1.0_f32, border));

    let c = rect.center();
    match kind {
        DownloadKind::YouTube { .. } => {
            let pts = vec![
                pos2(c.x - 5.5, c.y - 7.0),
                pos2(c.x + 8.5, c.y),
                pos2(c.x - 5.5, c.y + 7.0),
            ];
            painter.add(egui::Shape::convex_polygon(pts, fg, Stroke::NONE));
        }
        DownloadKind::Torrent { .. } => {
            let stroke = Stroke::new(1.8_f32, fg);
            painter.circle_stroke(c, 3.0, stroke);
            painter.circle_stroke(c, 8.2, Stroke::new(1.3_f32, rgba(48, 209, 88, 175)));
            painter.circle_filled(pos2(c.x + 6.5, c.y - 5.0), 2.2, fg);
            painter.circle_filled(pos2(c.x - 6.5, c.y + 5.0), 2.2, fg);
        }
        DownloadKind::Http => {
            let stroke = Stroke::new(1.8_f32, fg);
            // Vertical arrow shaft + chevron + horizontal tray base
            painter.line_segment([pos2(c.x, c.y - 8.0), pos2(c.x, c.y + 3.0)], stroke);
            painter.line_segment([pos2(c.x - 4.5, c.y - 1.5), pos2(c.x, c.y + 3.2)], stroke);
            painter.line_segment([pos2(c.x + 4.5, c.y - 1.5), pos2(c.x, c.y + 3.2)], stroke);
            painter.line_segment([pos2(c.x - 7.5, c.y + 7.5), pos2(c.x + 7.5, c.y + 7.5)], stroke);
        }
    }
}

/// 34x34 or 36x36 circular Frosted Liquid Glass icon button with crisp vector geometry.
pub fn circle_glass_button(
    ui: &mut Ui,
    icon: VectorIcon,
    size: f32,
    tooltip: &str,
    destructive: bool,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let fill = if resp.is_pointer_button_down_on() {
        MeowsicPalette::SURFACE_PRESSED
    } else if resp.hovered() {
        if destructive {
            Color32::from_rgba_unmultiplied(255, 69, 58, 45)
        } else {
            MeowsicPalette::SURFACE_HOVER
        }
    } else {
        MeowsicPalette::GLASS_FILL
    };

    let stroke_color = if resp.hovered() && destructive {
        MeowsicPalette::ERROR_RED
    } else if resp.hovered() {
        Color32::from_white_alpha(64)
    } else {
        MeowsicPalette::GLASS_RIM_SOFT
    };

    let icon_color = if destructive && resp.hovered() {
        MeowsicPalette::ERROR_RED
    } else {
        MeowsicPalette::ICON_IDLE
    };

    let painter = ui.painter();
    let radius = size * 0.5;
    painter.rect_filled(rect, Rounding::same(radius), fill);
    painter.rect_stroke(rect, Rounding::same(radius), Stroke::new(1.0_f32, stroke_color));
    paint_vector_icon(painter, rect.center(), size * 0.36, icon, icon_color);

    resp.on_hover_text(tooltip)
}

fn paint_vector_icon(painter: &egui::Painter, c: Pos2, r: f32, icon: VectorIcon, color: Color32) {
    match icon {
        VectorIcon::Play => {
            let pts = vec![
                pos2(c.x - r * 0.42, c.y - r * 0.65),
                pos2(c.x + r * 0.72, c.y),
                pos2(c.x - r * 0.42, c.y + r * 0.65),
            ];
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        VectorIcon::Pause => {
            let bar_w = (r * 0.34).max(2.2);
            let bar_h = r * 1.18;
            let gap = r * 0.24;
            let left = Rect::from_center_size(pos2(c.x - gap - bar_w * 0.5, c.y), vec2(bar_w, bar_h));
            let right = Rect::from_center_size(pos2(c.x + gap + bar_w * 0.5, c.y), vec2(bar_w, bar_h));
            painter.rect_filled(left, Rounding::same(1.5), color);
            painter.rect_filled(right, Rounding::same(1.5), color);
        }
        VectorIcon::Folder => {
            let body = Rect::from_center_size(pos2(c.x, c.y + r * 0.12), vec2(r * 1.45, r * 1.02));
            painter.rect_stroke(body, Rounding::same(2.0), Stroke::new(1.3_f32, color));
            let tab = Rect::from_min_max(
                pos2(body.min.x, body.min.y - r * 0.28),
                pos2(body.min.x + r * 0.65, body.min.y + 0.5),
            );
            painter.rect_filled(tab, Rounding::same(1.5), color);
        }
        VectorIcon::Delete => {
            let s = r * 0.55;
            let stroke = Stroke::new(1.5_f32, color);
            painter.line_segment([pos2(c.x - s, c.y - s), pos2(c.x + s, c.y + s)], stroke);
            painter.line_segment([pos2(c.x + s, c.y - s), pos2(c.x - s, c.y + s)], stroke);
        }
        VectorIcon::Settings => {
            let outer_r = r * 0.72;
            painter.circle_stroke(c, outer_r * 0.58, Stroke::new(1.5_f32, color));
            for i in 0..6 {
                let ang = (i as f32) * std::f32::consts::TAU / 6.0;
                let p1 = pos2(c.x + ang.cos() * outer_r * 0.62, c.y + ang.sin() * outer_r * 0.62);
                let p2 = pos2(c.x + ang.cos() * outer_r * 1.02, c.y + ang.sin() * outer_r * 1.02);
                painter.line_segment([p1, p2], Stroke::new(1.8_f32, color));
            }
        }
    }
}

/// Meowsic floating pill tab bar (active capsule = 12% white + #FA243C text).
pub fn glass_tab_bar<T: Copy + PartialEq, S: AsRef<str>>(
    ui: &mut Ui,
    tabs: &[(T, S)],
    current: &mut T,
) {
    meowsic_glass_pill_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().button_padding = vec2(11.0, 4.0);
            for (value, label) in tabs {
                let value = *value;
                let selected = *current == value;
                let fill = if selected {
                    MeowsicPalette::GLASS_CAPSULE_ACTIVE
                } else {
                    Color32::TRANSPARENT
                };
                let stroke = if selected {
                    Stroke::new(1.0_f32, Color32::from_white_alpha(36))
                } else {
                    Stroke::NONE
                };
                let text_color = if selected {
                    MeowsicPalette::APPLE_RED
                } else {
                    MeowsicPalette::ICON_IDLE
                };

                let btn = egui::Button::new(
                    RichText::new(label.as_ref())
                        .color(text_color)
                        .size(12.5)
                        .strong(),
                )
                    .fill(fill)
                    .stroke(stroke)
                    .rounding(Rounding::same(255.0))
                    .min_size(vec2(0.0, 26.0));

                if ui.add(btn).clicked() {
                    *current = value;
                }
            }
        });
    });
}

/// Crisp 6px Meowsic pill progress bar (crimson active, green done, amber paused, red failed).
pub fn meowsic_progress_bar(ui: &mut Ui, fraction: f32, paused: bool, failed: bool) -> Response {
    let f = fraction.clamp(0.0, 1.0);
    let desired = vec2(ui.available_width().max(80.0), 6.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());

    let painter = ui.painter();
    let radius = Rounding::same(3.0);
    painter.rect_filled(rect, radius, MeowsicPalette::PROGRESS_TRACK);

    let fill_color = if failed {
        MeowsicPalette::ERROR_RED
    } else if f >= 1.0 {
        MeowsicPalette::SUCCESS_GREEN
    } else if paused {
        MeowsicPalette::WARNING_AMBER
    } else {
        MeowsicPalette::APPLE_RED
    };

    if f > 0.0 {
        let mut fill_rect = rect;
        fill_rect.max.x = (rect.min.x + rect.width() * f).max(rect.min.x + 4.0).min(rect.max.x);
        painter.rect_filled(fill_rect, radius, fill_color);
    }

    resp
}

/// 8-chunk (or N-chunk) mini pill visualizer for multi-threaded HTTP downloads.
pub fn meowsic_chunk_pills(ui: &mut Ui, chunks: &[ChunkState]) {
    if chunks.is_empty() {
        return;
    }
    let count = chunks.len().min(16);
    let gap = 3.0_f32;
    let total_w = ui.available_width().max(120.0);
    let pill_w = ((total_w - gap * (count.saturating_sub(1) as f32)) / (count as f32)).max(6.0);

    let (row_rect, _) = ui.allocate_exact_size(vec2(total_w, 6.0), Sense::hover());
    let painter = ui.painter();
    let radius = Rounding::same(3.0);

    for (i, chunk) in chunks.iter().take(count).enumerate() {
        let x0 = row_rect.min.x + (i as f32) * (pill_w + gap);
        let seg = Rect::from_min_max(pos2(x0, row_rect.min.y), pos2(x0 + pill_w, row_rect.max.y));
        painter.rect_filled(seg, radius, MeowsicPalette::PROGRESS_TRACK);

        let frac = chunk.fraction();
        if frac > 0.0 {
            let color = if chunk.completed {
                MeowsicPalette::SUCCESS_GREEN
            } else {
                MeowsicPalette::APPLE_RED
            };
            let mut fill = seg;
            fill.max.x = (seg.min.x + seg.width() * frac).min(seg.max.x);
            painter.rect_filled(fill, radius, color);
        }
    }
}

pub fn pill_badge(ui: &mut Ui, text: &str, fg: Color32, bg: Color32, border: Color32) -> Response {
    Frame::none()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .rounding(Rounding::same(255.0))
        .inner_margin(Margin::symmetric(8.0, 2.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).color(fg).strong());
        })
        .response
}
