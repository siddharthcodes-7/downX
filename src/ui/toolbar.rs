use crate::ui::theme::{
    circle_glass_button, glass_pill_button, glass_tab_bar, pill_badge, primary_pill_button,
    MeowsicPalette, VectorIcon,
};
use eframe::egui::{self, pos2, vec2, Color32, RichText, Rounding, Stroke};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueFilter {
    All,
    Active,
    YouTube,
    Torrents,
    Completed,
    Paused,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TabCounts {
    pub all: usize,
    pub active: usize,
    pub youtube: usize,
    pub torrents: usize,
    pub completed: usize,
    pub paused: usize,
}

pub enum ToolbarAction {
    OpenAddUrl,
    OpenTorrentPicker,
    OpenSettings,
}

fn tab_label(name: &str, count: usize) -> String {
    if count > 0 {
        format!("{name} ({count})")
    } else {
        name.to_string()
    }
}

pub fn show_toolbar(
    ctx: &egui::Context,
    filter: &mut QueueFilter,
    search_query: &mut String,
    counts: &TabCounts,
) -> Option<ToolbarAction> {
    let mut action = None;

    let tabs = [
        (QueueFilter::All, tab_label("All", counts.all)),
        (QueueFilter::Active, tab_label("Active", counts.active)),
        (QueueFilter::YouTube, tab_label("YouTube", counts.youtube)),
        (QueueFilter::Torrents, tab_label("Torrents", counts.torrents)),
        (QueueFilter::Completed, tab_label("Completed", counts.completed)),
        (QueueFilter::Paused, tab_label("Paused", counts.paused)),
    ];

    egui::TopBottomPanel::top("meowsic_toolbar")
        .exact_height(58.0)
        .frame(
            egui::Frame::none()
                .fill(MeowsicPalette::CANVAS_AMOLED)
                .inner_margin(egui::Margin::symmetric(20.0, 10.0)),
        )
        .show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                // Zone 1 (Left): Brand mark "downX" + "v2" micro-pill
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.label(
                        RichText::new("down")
                            .size(21.0)
                            .strong()
                            .color(MeowsicPalette::TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new("X")
                            .size(21.0)
                            .strong()
                            .color(MeowsicPalette::APPLE_RED),
                    );
                    ui.add_space(7.0);
                    pill_badge(
                        ui,
                        "v2",
                        MeowsicPalette::TEXT_SECONDARY,
                        MeowsicPalette::SURFACE_CARD,
                        Color32::from_white_alpha(28),
                    );
                });

                // Adaptive responsive centering gap between Left brand and Center tab capsule
                let avail_w = ui.available_width();
                let search_w = (avail_w * 0.19).clamp(124.0, 210.0);
                let est_tabs_w = 400.0_f32;
                let est_right_w = search_w + 228.0;
                let center_gap = ((avail_w - est_tabs_w - est_right_w) * 0.5).max(10.0);
                ui.add_space(center_gap);

                // Zone 2 (Center): Floating Liquid Glass tab bar
                glass_tab_bar(ui, &tabs, filter);

                // Zone 3 (Right): Search pill + Torrent + Add URL + 36x36 Settings
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.spacing_mut().button_padding = vec2(12.0, 6.0);

                    if circle_glass_button(ui, VectorIcon::Settings, 36.0, "Settings", false)
                        .clicked()
                    {
                        action = Some(ToolbarAction::OpenSettings);
                    }

                    if primary_pill_button(ui, "+ Add URL").clicked() {
                        action = Some(ToolbarAction::OpenAddUrl);
                    }

                    if glass_pill_button(ui, "+ Torrent").clicked() {
                        action = Some(ToolbarAction::OpenTorrentPicker);
                    }

                    let search_id = ui.make_persistent_id("meowsic_search_input");
                    let is_focused = ui.memory(|m| m.has_focus(search_id));
                    let search_stroke = if is_focused {
                        Stroke::new(1.5_f32, MeowsicPalette::APPLE_RED)
                    } else {
                        Stroke::new(1.0_f32, Color32::from_white_alpha(30))
                    };

                    egui::Frame::none()
                        .fill(MeowsicPalette::SEARCH_BG)
                        .rounding(Rounding::same(255.0))
                        .stroke(search_stroke)
                        .inner_margin(egui::Margin::symmetric(11.0, 6.0))
                        .show(ui, |ui| {
                            ui.set_width((search_w - 22.0).max(110.0));
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                // Magnifying glass icon
                                let (icon_rect, _) =
                                    ui.allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover());
                                let p = ui.painter();
                                let c = pos2(icon_rect.center().x - 1.0, icon_rect.center().y - 1.0);
                                let stroke = Stroke::new(1.3_f32, MeowsicPalette::TEXT_MUTED);
                                p.circle_stroke(c, 4.2, stroke);
                                p.line_segment(
                                    [pos2(c.x + 3.0, c.y + 3.0), pos2(c.x + 6.5, c.y + 6.5)],
                                    stroke,
                                );

                                let input_w = if search_query.is_empty() {
                                    ui.available_width()
                                } else {
                                    (ui.available_width() - 18.0).max(40.0)
                                };
                                ui.add_sized(
                                    vec2(input_w, 22.0),
                                    egui::TextEdit::singleline(search_query)
                                        .id(search_id)
                                        .frame(false)
                                        .hint_text(
                                            RichText::new("Search downloads...")
                                                .color(MeowsicPalette::TEXT_MUTED),
                                        ),
                                );

                                if !search_query.is_empty()
                                    && ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("×")
                                                    .size(13.0)
                                                    .color(MeowsicPalette::TEXT_MUTED),
                                            )
                                            .frame(false),
                                        )
                                        .clicked()
                                {
                                    search_query.clear();
                                }
                            });
                        });
                });
            });
        });

    action
}
