use super::annotator;
use super::model::{AbPickerMode, AbPickerState, AbVariant, WidgetAction, parse_hex_color};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::widgets::{
    ButtonKind, FieldStyle, TextButton, Tone, badge, paint_focus_ring, paint_hover, paint_icon,
    text_field, tool_chip,
};
use egui::{
    Align2, CornerRadius, Key, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;

fn paint_variant_mockup(painter: &egui::Painter, p: &Palette, rect: Rect, variant: &AbVariant, zoom: f32) {
    let accent = parse_hex_color(&variant.accent_hex).unwrap_or(p.accent);
    painter.rect_filled(rect, CornerRadius::same(8), p.surface1);

    let pad = (14.0 * zoom).clamp(8.0, 26.0);
    let inner = rect.shrink(pad);
    if inner.width() < 24.0 || inner.height() < 24.0 {
        return;
    }

    // Top badge + title
    let header_h = (28.0 * zoom).clamp(20.0, 42.0);
    let header = Rect::from_min_size(inner.min, Vec2::new(inner.width(), header_h));
    painter.rect_filled(header, CornerRadius::same(6), accent.gamma_multiply(0.18));
    painter.rect_stroke(header, CornerRadius::same(6), Stroke::new(1.0, accent), StrokeKind::Inside);
    painter.text(
        Pos2::new(header.left() + 10.0, header.center().y),
        Align2::LEFT_CENTER,
        &variant.label,
        ui_font(Weight::SemiBold, (12.5 * zoom).clamp(10.0, 18.0)),
        p.foreground,
    );

    // Simulated rows reflecting visual style difference between variants
    let row_h = (24.0 * zoom).clamp(16.0, 38.0);
    let row_gap = (6.0 * zoom).clamp(4.0, 12.0);
    let mut y = header.bottom() + row_gap * 1.5;
    for row in 0..4 {
        if y + row_h > inner.bottom() - 22.0 {
            break;
        }
        let row_rect = Rect::from_min_size(Pos2::new(inner.left(), y), Vec2::new(inner.width(), row_h));
        let is_pill = variant.id.contains('b');
        let cr = CornerRadius::same(if is_pill { (row_h * 0.45).round() as u8 } else { 5 });
        let fill = if row == 0 { accent.gamma_multiply(0.14) } else { p.surface2 };
        painter.rect_filled(row_rect, cr, fill);
        painter.rect_stroke(row_rect, cr, Stroke::new(1.0, if row == 0 { accent } else { p.border }), StrokeKind::Inside);
        painter.circle_filled(
            Pos2::new(row_rect.left() + 12.0, row_rect.center().y),
            4.0,
            if row == 0 { accent } else { p.foreground_extra_muted },
        );
        let label = variant
            .metrics
            .get(row)
            .map(String::as_str)
            .unwrap_or(if row == 0 { "Active thread" } else { "Workspace item" });
        painter.text(
            Pos2::new(row_rect.left() + 24.0, row_rect.center().y),
            Align2::LEFT_CENTER,
            label,
            ui_font(Weight::Regular, (11.5 * zoom).clamp(9.5, 16.0)),
            p.foreground,
        );
        y += row_h + row_gap;
    }

    // Bottom summary strip
    painter.text(
        Pos2::new(inner.left(), inner.bottom()),
        Align2::LEFT_BOTTOM,
        &variant.summary,
        ui_font(Weight::Regular, 11.0),
        p.foreground_muted,
    );
}

pub fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut AbPickerState,
    request_id: &str,
) -> WidgetAction {
    // Inline handoff to Widget #1 (Annotator)
    if let Some(mut ann) = state.annotating.take() {
        let mut keep_open = true;
        let mut result_action = WidgetAction::None;
        ui.horizontal(|ui| {
            badge(ui, p, Tone::Accent, "Annotate Handoff");
            ui.label(
                egui::RichText::new("Mark up the selected variant, then return to A/B Picker.")
                    .font(ui_font(Weight::Regular, 12.0))
                    .color(p.foreground_muted),
            );
        });
        ui.add_space(6.0);
        match annotator::show(ui, p, &mut ann, &format!("{request_id}_handoff"), "Attach Annotations") {
            WidgetAction::Submit(json) => {
                state.annotations = Some(json);
                keep_open = false;
                result_action = WidgetAction::Changed;
            }
            WidgetAction::Cancel => {
                keep_open = false;
            }
            WidgetAction::Changed => {
                result_action = WidgetAction::Changed;
            }
            WidgetAction::None => {}
        }
        if keep_open {
            state.annotating = Some(ann);
        }
        return result_action;
    }

    let mut action = WidgetAction::None;

    // Mode segmented bar + Zoom controls
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for mode in AbPickerMode::ALL {
            let on = state.mode == mode;
            let resp = tool_chip(ui, p, None, mode.label(), on, mode.label());
            resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, mode.label()));
            if resp.clicked() {
                state.mode = mode;
                action = WidgetAction::Changed;
            }
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if TextButton::new(ButtonKind::Ghost, "+").show(ui, p).clicked() {
                state.zoom = (state.zoom + 0.15).min(1.6);
                action = WidgetAction::Changed;
            }
            let pct = format!("{:.0}%", state.zoom * 100.0);
            if TextButton::new(ButtonKind::Ghost, &pct).show(ui, p).clicked() {
                state.zoom = 1.0;
                action = WidgetAction::Changed;
            }
            if TextButton::new(ButtonKind::Ghost, "-").show(ui, p).clicked() {
                state.zoom = (state.zoom - 0.15).max(0.7);
                action = WidgetAction::Changed;
            }
        });
    });

    ui.add_space(8.0);

    let avail_w = ui.available_width().max(280.0).floor();
    let stage_h = 250.0;

    match state.mode {
        AbPickerMode::Swipe | AbPickerMode::Unknown => {
            let first = state.variants.first().cloned();
            let second = state.variants.get(1).cloned().or_else(|| first.clone());
            if let (Some(a), Some(b)) = (first, second) {
                let id = ui.make_persistent_id(("ab_swipe", request_id));
                let (rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, stage_h), Sense::hover());
                let resp = ui.interact(rect, id, Sense::click_and_drag());
                resp.widget_info(|| {
                    WidgetInfo::slider(
                        true,
                        f64::from((state.split * 100.0).round()),
                        "Before and after swipe divider percentage",
                    )
                });

                if (resp.dragged() || resp.clicked())
                    && let Some(pos) = resp.interact_pointer_pos()
                {
                    state.split = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.08, 0.92);
                    action = WidgetAction::Changed;
                    ui.ctx().request_repaint();
                }
                if resp.has_focus() {
                    if ui.input(|i| i.key_pressed(Key::ArrowLeft)) {
                        state.split = (state.split - 0.05).clamp(0.08, 0.92);
                        action = WidgetAction::Changed;
                    }
                    if ui.input(|i| i.key_pressed(Key::ArrowRight)) {
                        state.split = (state.split + 0.05).clamp(0.08, 0.92);
                        action = WidgetAction::Changed;
                    }
                }

                let split_x = (rect.left() + rect.width() * state.split).round();
                let left_clip = Rect::from_min_max(rect.min, Pos2::new(split_x, rect.bottom()));
                let right_clip = Rect::from_min_max(Pos2::new(split_x, rect.top()), rect.max);

                paint_variant_mockup(&ui.painter_at(left_clip), p, rect, &a, state.zoom);
                paint_variant_mockup(&ui.painter_at(right_clip), p, rect, &b, state.zoom);

                let painter = ui.painter_at(rect);
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(8),
                    Stroke::new(1.0, if resp.has_focus() { p.border_focus } else { p.border }),
                    StrokeKind::Inside,
                );
                // Curtain divider line & draggable handle knob
                painter.line_segment(
                    [Pos2::new(split_x, rect.top()), Pos2::new(split_x, rect.bottom())],
                    Stroke::new(2.0, p.accent),
                );
                let knob = Pos2::new(split_x, rect.center().y);
                painter.circle_filled(knob, 13.0, p.surface0);
                painter.circle_stroke(knob, 13.0, Stroke::new(2.0, p.accent));
                paint_icon(ui, Icon::ArrowLeftRight, knob, 13.0, p.accent);

                // Before / After corner pills
                let pill_a = Rect::from_min_size(rect.min + Vec2::new(8.0, 8.0), Vec2::new(62.0, 20.0));
                painter.rect_filled(pill_a, CornerRadius::same(10), p.surface0.gamma_multiply(0.9));
                painter.text(pill_a.center(), Align2::CENTER_CENTER, &a.badge, ui_font(Weight::Medium, 11.0), p.foreground);

                let pill_b = Rect::from_min_size(Pos2::new(rect.right() - 70.0, rect.top() + 8.0), Vec2::new(62.0, 20.0));
                painter.rect_filled(pill_b, CornerRadius::same(10), p.surface0.gamma_multiply(0.9));
                painter.text(pill_b.center(), Align2::CENTER_CENTER, &b.badge, ui_font(Weight::Medium, 11.0), p.foreground);

                paint_focus_ring(ui, p, rect, &resp);
            }
        }
        AbPickerMode::SideBySide => {
            let gap = 10.0;
            let card_w = ((avail_w - gap) * 0.5).floor().max(120.0);
            ui.horizontal_top(|ui| {
                for variant in state.variants.iter().take(2) {
                    let selected = state.selected_id == variant.id;
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(card_w, stage_h), Sense::click());
                    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &variant.label));
                    paint_variant_mockup(&ui.painter_at(rect), p, rect, variant, state.zoom);
                    ui.painter().rect_stroke(
                        rect,
                        CornerRadius::same(8),
                        Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { p.accent } else { p.border }),
                        StrokeKind::Inside,
                    );
                    paint_focus_ring(ui, p, rect, &resp);
                    if resp.clicked() {
                        state.selected_id = variant.id.clone();
                        action = WidgetAction::Changed;
                    }
                    ui.add_space(gap);
                }
            });
        }
        AbPickerMode::Variants => {
            let cols = state.variants.len().clamp(2, 4);
            let gap = 10.0;
            let card_w = ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32).floor().max(140.0);
            let variants = state.variants.clone();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
                for variant in &variants {
                    let selected = state.selected_id == variant.id;
                    let starred = state.starred_id.as_deref() == Some(variant.id.as_str());
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(card_w, 180.0), Sense::click());
                    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &variant.label));
                    paint_hover(ui, p, resp.id, rect, CornerRadius::same(8), resp.hovered() || resp.has_focus());
                    paint_variant_mockup(&ui.painter_at(rect), p, rect, variant, (state.zoom * 0.85).clamp(0.65, 1.2));
                    ui.painter().rect_stroke(
                        rect,
                        CornerRadius::same(8),
                        Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { p.accent } else { p.border }),
                        StrokeKind::Inside,
                    );
                    // Star button in top-right corner
                    let star_rect = Rect::from_min_size(Pos2::new(rect.right() - 28.0, rect.top() + 6.0), Vec2::splat(22.0));
                    let star_resp = ui.interact(
                        star_rect,
                        ui.make_persistent_id(("ab_star", request_id, &variant.id)),
                        Sense::click(),
                    );
                    star_resp.widget_info(|| WidgetInfo::selected(Role::Button, true, starred, format!("Star {}", variant.label)));
                    paint_icon(
                        ui,
                        Icon::Star,
                        star_rect.center(),
                        14.0,
                        if starred { p.status_warning } else { p.foreground_muted },
                    );
                    paint_focus_ring(ui, p, rect, &resp);
                    if star_resp.clicked() {
                        state.starred_id = if starred { None } else { Some(variant.id.clone()) };
                        state.selected_id = variant.id.clone();
                        action = WidgetAction::Changed;
                    } else if resp.clicked() {
                        state.selected_id = variant.id.clone();
                        action = WidgetAction::Changed;
                    }
                }
            });
        }
    }

    // Optional note + annotations badge
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        let field_w = (avail_w - 150.0).clamp(160.0, 400.0);
        if text_field(
            ui,
            p,
            ("ab_note", request_id),
            &mut state.note,
            "Optional feedback note…",
            field_w,
            FieldStyle::default(),
        )
        .changed()
        {
            action = WidgetAction::Changed;
        }
        if state.annotations.is_some() {
            badge(ui, p, Tone::Success, "Annotated");
        }
    });

    // Action row: Pick A, Pick B, Annotate..., Cancel, Approve
    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        let id_a = state.variants.first().map(|v| v.id.clone());
        let id_b = state.variants.get(1).map(|v| v.id.clone());
        if let Some(a) = id_a
            && TextButton::new(
                if state.selected_id == a { ButtonKind::Primary } else { ButtonKind::Secondary },
                "Pick A",
            )
            .show(ui, p)
            .clicked()
        {
            state.selected_id = a;
            action = WidgetAction::Submit(state.to_response_json());
        }
        if let Some(b) = id_b
            && TextButton::new(
                if state.selected_id == b { ButtonKind::Primary } else { ButtonKind::Secondary },
                "Pick B",
            )
            .show(ui, p)
            .clicked()
        {
            state.selected_id = b;
            action = WidgetAction::Submit(state.to_response_json());
        }
        if TextButton::new(ButtonKind::Secondary, "Annotate…")
            .icon(Icon::Pencil)
            .show(ui, p)
            .clicked()
        {
            state.start_annotating();
            action = WidgetAction::Changed;
        }
        ui.label(
            egui::RichText::new(format!("Selected: {}", state.selected_id))
                .font(ui_mono(11.0))
                .color(p.foreground_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if TextButton::new(ButtonKind::Primary, "Approve")
                .icon(Icon::Check)
                .show(ui, p)
                .clicked()
            {
                action = WidgetAction::Submit(state.to_response_json());
            }
            if TextButton::new(ButtonKind::Ghost, "Cancel").show(ui, p).clicked() {
                action = WidgetAction::Cancel;
            }
        });
    });

    action
}
