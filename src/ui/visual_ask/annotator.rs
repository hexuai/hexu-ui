use super::model::{
    AnnotationEntry, AnnotatorState, AnnotatorTool, ArrowAnnotation, AsyncImageSlot, BoxAnnotation,
    INK_SWATCHES, NormPoint, PinAnnotation, StrokeAnnotation, WidgetAction, ink_color_from_hex,
};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::widgets::{
    ButtonKind, FieldStyle, TextButton, Tone, badge, paint_focus_ring, paint_hover, text_field,
    tool_chip,
};
use egui::{
    Align2, Color32, CornerRadius, Key, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo,
};
use fastframe_fonts::Weight;
use std::sync::{Arc, Mutex};

const CANVAS_HEIGHT: f32 = 300.0;

fn start_background_image_load(ctx: &egui::Context, state: &mut AnnotatorState) {
    if state.source_loaded {
        return;
    }
    state.source_loaded = true;
    let path = state.image_path.clone();
    let b64 = state.image_base64.clone();
    if path.is_none() && b64.is_none() {
        return;
    }
    let slot = Arc::new(Mutex::new(None));
    state.image_slot = AsyncImageSlot::Loading(Arc::clone(&slot));
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("visual-ask-img".into())
        .spawn(move || {
            let decoded = decode_image_source(path.as_deref(), b64.as_deref());
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(decoded);
            }
            ctx.request_repaint();
        })
        .ok();
}

fn decode_image_source(path: Option<&str>, b64: Option<&str>) -> Result<egui::ColorImage, String> {
    use base64::Engine as _;
    let bytes = if let Some(raw) = b64 {
        let payload = raw
            .split_once(',')
            .map_or(raw, |(_, data)| data)
            .trim();
        base64::engine::general_purpose::STANDARD
            .decode(payload)
            .map_err(|e| format!("Invalid base64 image: {e}"))?
    } else if let Some(path) = path {
        std::fs::read(path).map_err(|e| format!("Could not read image: {e}"))?
    } else {
        return Err("No image source".to_owned());
    };
    let img = image::load_from_memory(&bytes)
        .map_err(|e| format!("Unsupported image format: {e}"))?
        .to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

fn poll_image_slot(ctx: &egui::Context, state: &mut AnnotatorState, request_id: &str) {
    let finished = match &state.image_slot {
        AsyncImageSlot::Loading(slot) => slot.lock().ok().and_then(|mut g| g.take()),
        _ => None,
    };
    if let Some(result) = finished {
        state.image_slot = match result {
            Ok(color_img) => {
                let size = color_img.resolution();
                let tex = ctx.load_texture(
                    format!("visual_ask_annotator_{request_id}"),
                    color_img,
                    egui::TextureOptions::LINEAR,
                );
                AsyncImageSlot::Ready(tex, size)
            }
            Err(err) => AsyncImageSlot::Failed(err),
        };
    }
}

fn to_norm(rect: Rect, pos: Pos2) -> NormPoint {
    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    NormPoint::clamped((pos.x - rect.left()) / w, (pos.y - rect.top()) / h)
}

fn from_norm(rect: Rect, pt: NormPoint) -> Pos2 {
    Pos2::new(
        rect.left() + pt.x.clamp(0.0, 1.0) * rect.width(),
        rect.top() + pt.y.clamp(0.0, 1.0) * rect.height(),
    )
}

fn paint_arrow(painter: &egui::Painter, start: Pos2, end: Pos2, color: Color32) {
    let stroke = Stroke::new(2.5, color);
    painter.line_segment([start, end], stroke);
    let dir = end - start;
    let len = dir.length();
    if len < 4.0 {
        return;
    }
    let u = dir / len;
    let perp = Vec2::new(-u.y, u.x);
    let head = 11.0;
    let left = end - u * head + perp * (head * 0.45);
    let right = end - u * head - perp * (head * 0.45);
    painter.line_segment([end, left], stroke);
    painter.line_segment([end, right], stroke);
}

fn paint_fallback_mockup(ui: &Ui, p: &Palette, rect: Rect, status_label: Option<&str>) {
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(8), p.surface1);
    let top_bar = Rect::from_min_max(rect.min, Pos2::new(rect.right(), rect.top() + 34.0));
    painter.rect_filled(top_bar, CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }, p.surface2);
    painter.line_segment(
        [Pos2::new(rect.left(), top_bar.bottom()), Pos2::new(rect.right(), top_bar.bottom())],
        Stroke::new(1.0, p.border),
    );
    painter.text(
        Pos2::new(top_bar.left() + 14.0, top_bar.center().y),
        Align2::LEFT_CENTER,
        status_label.unwrap_or("Preview Canvas · Checkout Summary"),
        ui_font(Weight::Medium, 12.0),
        p.foreground_muted,
    );

    // Subtle wireframe cards inside fallback preview so annotations have concrete targets
    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + 18.0, top_bar.bottom() + 16.0),
        Pos2::new(rect.right() - 18.0, rect.bottom() - 16.0),
    );
    let left_col = Rect::from_min_max(
        inner.min,
        Pos2::new(inner.left() + inner.width() * 0.52, inner.bottom()),
    );
    let right_col = Rect::from_min_max(
        Pos2::new(left_col.right() + 14.0, inner.top()),
        inner.max,
    );
    painter.rect_filled(left_col, CornerRadius::same(6), p.surface2);
    painter.rect_stroke(left_col, CornerRadius::same(6), Stroke::new(1.0, p.border), StrokeKind::Inside);
    for row in 0..4 {
        let y = left_col.top() + 18.0 + row as f32 * 36.0;
        let line_w = left_col.width() * if row == 0 { 0.62 } else { 0.82 };
        let bar = Rect::from_min_size(Pos2::new(left_col.left() + 14.0, y), Vec2::new(line_w, 12.0));
        painter.rect_filled(bar, CornerRadius::same(4), p.surface3);
    }

    let cta_card = Rect::from_min_size(right_col.min, Vec2::new(right_col.width(), 72.0));
    painter.rect_filled(cta_card, CornerRadius::same(6), p.surface2);
    painter.rect_stroke(cta_card, CornerRadius::same(6), Stroke::new(1.0, p.border_accent), StrokeKind::Inside);
    let cta_btn = Rect::from_min_size(
        Pos2::new(cta_card.left() + 12.0, cta_card.top() + 20.0),
        Vec2::new((cta_card.width() - 24.0).max(40.0), 30.0),
    );
    painter.rect_filled(cta_btn, CornerRadius::same(6), p.accent.gamma_multiply(0.25));
    painter.rect_stroke(cta_btn, CornerRadius::same(6), Stroke::new(1.0, p.accent), StrokeKind::Inside);
    painter.text(
        cta_btn.center(),
        Align2::CENTER_CENTER,
        "Place order · $48.00",
        ui_font(Weight::Medium, 12.0),
        p.foreground,
    );

    let lower_card = Rect::from_min_max(
        Pos2::new(right_col.left(), cta_card.bottom() + 12.0),
        right_col.max,
    );
    if lower_card.height() > 24.0 {
        painter.rect_filled(lower_card, CornerRadius::same(6), p.surface2);
        painter.rect_stroke(lower_card, CornerRadius::same(6), Stroke::new(1.0, p.border), StrokeKind::Inside);
    }
}

pub fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut AnnotatorState,
    request_id: &str,
    submit_label: &str,
) -> WidgetAction {
    start_background_image_load(ui.ctx(), state);
    poll_image_slot(ui.ctx(), state, request_id);

    let mut action = WidgetAction::None;

    // Toolbar row: drawing tools + ink swatches + Undo/Clear
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for tool in AnnotatorTool::ALL {
            let icon = match tool {
                AnnotatorTool::Freehand => Icon::Pencil,
                AnnotatorTool::Arrow => Icon::ArrowRight,
                AnnotatorTool::Box => Icon::SquareDot,
                AnnotatorTool::Pin => Icon::Pin,
                AnnotatorTool::Unknown => Icon::Pencil,
            };
            let on = state.tool == tool;
            let resp = tool_chip(ui, p, Some(icon), tool.label(), on, tool.label());
            resp.widget_info(|| WidgetInfo::selected(Role::Button, true, on, tool.label()));
            if resp.clicked() {
                state.tool = tool;
                action = WidgetAction::Changed;
            }
        }

        ui.add_space(6.0);

        // Curated ink color swatches
        for (idx, swatch) in INK_SWATCHES.iter().enumerate() {
            let selected = state.ink_index == idx;
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
            resp.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, format!("Ink color {}", swatch.name)));
            paint_hover(ui, p, resp.id, rect, CornerRadius::same(11), resp.hovered() || resp.has_focus());
            ui.painter().circle_filled(rect.center(), 7.0, swatch.color);
            if selected {
                ui.painter().circle_stroke(rect.center(), 9.5, Stroke::new(1.5, p.foreground));
            }
            paint_focus_ring(ui, p, rect, &resp);
            if resp.clicked() {
                state.ink_index = idx;
                action = WidgetAction::Changed;
            }
        }

        ui.add_space(6.0);
        if TextButton::new(ButtonKind::Ghost, "Undo")
            .icon(Icon::Undo2)
            .enabled(!state.entries.is_empty())
            .show(ui, p)
            .clicked()
        {
            state.undo();
            action = WidgetAction::Changed;
        }
        if TextButton::new(ButtonKind::Ghost, "Clear")
            .icon(Icon::Trash)
            .enabled(!state.entries.is_empty())
            .show(ui, p)
            .clicked()
        {
            state.clear();
            action = WidgetAction::Changed;
        }
    });

    if !state.caption.is_empty() {
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(&state.caption)
                .font(ui_font(Weight::Regular, 12.0))
                .color(p.foreground_muted),
        );
    }

    ui.add_space(6.0);

    // Interactive annotation canvas
    let canvas_w = ui.available_width().max(260.0).floor();
    let (canvas_rect, resp) = ui.allocate_exact_size(Vec2::new(canvas_w, CANVAS_HEIGHT), Sense::click_and_drag());
    resp.widget_info(|| {
        WidgetInfo::labeled(
            Role::Image,
            true,
            format!(
                "Annotation canvas, tool {}, {} marks",
                state.tool.label(),
                state.entries.len()
            ),
        )
    });

    match &state.image_slot {
        AsyncImageSlot::Ready(tex, _) => {
            ui.painter().rect_filled(canvas_rect, CornerRadius::same(8), p.surface1);
            ui.painter().image(
                tex.id(),
                canvas_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        AsyncImageSlot::Loading(_) => {
            paint_fallback_mockup(ui, p, canvas_rect, Some("Loading screenshot…"));
        }
        AsyncImageSlot::Failed(err) => {
            paint_fallback_mockup(ui, p, canvas_rect, Some(&format!("Fallback canvas ({err})")));
        }
        AsyncImageSlot::None => {
            paint_fallback_mockup(ui, p, canvas_rect, None);
        }
    }
    ui.painter().rect_stroke(
        canvas_rect,
        CornerRadius::same(8),
        Stroke::new(1.0, if resp.has_focus() { p.border_focus } else { p.border }),
        StrokeKind::Inside,
    );

    // Keyboard shortcut on focused canvas: Enter drops a pin at center, Backspace/Z undoes
    if resp.has_focus() {
        if ui.input(|i| i.key_pressed(Key::Backspace)) {
            state.undo();
            action = WidgetAction::Changed;
        } else if ui.input(|i| i.key_pressed(Key::Enter)) {
            let number = state.next_pin_number();
            let color = state.active_ink().hex.to_owned();
            state.entries.push(AnnotationEntry::Pin(PinAnnotation {
                number,
                color,
                position: NormPoint::clamped(0.5, 0.5),
                note: String::new(),
            }));
            state.selected_pin = Some(state.entries.len() - 1);
            action = WidgetAction::Changed;
        }
    }

    // Pointer interaction
    let ink_hex = state.active_ink().hex.to_owned();
    match state.tool {
        AnnotatorTool::Freehand | AnnotatorTool::Unknown => {
            if resp.drag_started()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                state.active_stroke = Some(StrokeAnnotation {
                    color: ink_hex,
                    points: vec![to_norm(canvas_rect, pos)],
                });
            }
            if resp.dragged()
                && let Some(pos) = resp.interact_pointer_pos()
                && let Some(stroke) = state.active_stroke.as_mut()
            {
                let pt = to_norm(canvas_rect, pos);
                let push = stroke.points.last().is_none_or(|last| {
                    (last.x - pt.x).hypot(last.y - pt.y) >= 0.004
                });
                if push {
                    stroke.points.push(pt);
                    ui.ctx().request_repaint();
                }
            }
            if resp.drag_stopped()
                && let Some(stroke) = state.active_stroke.take()
                && stroke.points.len() >= 2
            {
                state.entries.push(AnnotationEntry::Stroke(stroke));
                action = WidgetAction::Changed;
            }
        }
        AnnotatorTool::Arrow | AnnotatorTool::Box => {
            if resp.drag_started()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                let pt = to_norm(canvas_rect, pos);
                state.drag_start = Some(pt);
                state.drag_current = Some(pt);
            }
            if resp.dragged()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                state.drag_current = Some(to_norm(canvas_rect, pos));
                ui.ctx().request_repaint();
            }
            if resp.drag_stopped()
                && let (Some(start), Some(end)) = (state.drag_start.take(), state.drag_current.take())
                && (start.x - end.x).hypot(start.y - end.y) >= 0.01
            {
                let entry = if state.tool == AnnotatorTool::Arrow {
                    AnnotationEntry::Arrow(ArrowAnnotation { color: ink_hex, start, end })
                } else {
                    AnnotationEntry::Box(BoxAnnotation {
                        color: ink_hex,
                        min: NormPoint::clamped(start.x.min(end.x), start.y.min(end.y)),
                        max: NormPoint::clamped(start.x.max(end.x), start.y.max(end.y)),
                    })
                };
                state.entries.push(entry);
                action = WidgetAction::Changed;
            }
        }
        AnnotatorTool::Pin => {
            if resp.clicked()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                let pt = to_norm(canvas_rect, pos);
                // Check if clicking an existing pin selects it
                let hit = state.entries.iter().enumerate().rev().find_map(|(idx, e)| {
                    if let AnnotationEntry::Pin(pin) = e {
                        let pin_pos = from_norm(canvas_rect, pin.position);
                        (pin_pos.distance(pos) <= 14.0).then_some(idx)
                    } else {
                        None
                    }
                });
                if let Some(idx) = hit {
                    state.selected_pin = Some(idx);
                } else {
                    let number = state.next_pin_number();
                    state.entries.push(AnnotationEntry::Pin(PinAnnotation {
                        number,
                        color: ink_hex,
                        position: pt,
                        note: String::new(),
                    }));
                    state.selected_pin = Some(state.entries.len() - 1);
                    action = WidgetAction::Changed;
                }
            }
        }
    }

    // Paint committed annotations
    let painter = ui.painter_at(canvas_rect);
    for (idx, entry) in state.entries.iter().enumerate() {
        match entry {
            AnnotationEntry::Stroke(s) => {
                let color = ink_color_from_hex(&s.color);
                let pts: Vec<Pos2> = s.points.iter().map(|&pt| from_norm(canvas_rect, pt)).collect();
                if pts.len() >= 2 {
                    painter.add(egui::Shape::line(pts, Stroke::new(2.5, color)));
                }
            }
            AnnotationEntry::Arrow(a) => {
                paint_arrow(
                    &painter,
                    from_norm(canvas_rect, a.start),
                    from_norm(canvas_rect, a.end),
                    ink_color_from_hex(&a.color),
                );
            }
            AnnotationEntry::Box(b) => {
                let c = ink_color_from_hex(&b.color);
                let r = Rect::from_two_pos(from_norm(canvas_rect, b.min), from_norm(canvas_rect, b.max));
                painter.rect_filled(r, CornerRadius::same(4), c.gamma_multiply(0.12));
                painter.rect_stroke(r, CornerRadius::same(4), Stroke::new(2.0, c), StrokeKind::Inside);
            }
            AnnotationEntry::Pin(pin) => {
                let c = ink_color_from_hex(&pin.color);
                let center = from_norm(canvas_rect, pin.position);
                let selected = state.selected_pin == Some(idx);
                if selected {
                    painter.circle_stroke(center, 14.0, Stroke::new(2.0, p.foreground));
                }
                // White on the brighter inks is too faint for a High Contrast theme.
                let fill = if p.high_contrast { Color32::BLACK } else { c };
                let ring = if p.high_contrast { Stroke::new(2.0, c) } else { Stroke::NONE };
                painter.circle(center, 11.0, fill, ring);
                painter.text(
                    center,
                    Align2::CENTER_CENTER,
                    pin.number.to_string(),
                    ui_font(Weight::Bold, 11.0),
                    Color32::WHITE,
                );
                if !pin.note.trim().is_empty() {
                    let callout_pos = Pos2::new((center.x + 15.0).min(canvas_rect.right() - 120.0), center.y - 10.0);
                    let galley = painter.layout_no_wrap(
                        pin.note.clone(),
                        ui_font(Weight::Medium, 11.0),
                        p.foreground,
                    );
                    let bg = Rect::from_min_size(callout_pos, galley.size() + Vec2::new(10.0, 6.0));
                    painter.rect_filled(bg, CornerRadius::same(5), p.surface0.gamma_multiply(0.92));
                    painter.rect_stroke(bg, CornerRadius::same(5), Stroke::new(1.0, c), StrokeKind::Inside);
                    painter.galley(bg.min + Vec2::new(5.0, 3.0), galley, p.foreground);
                }
            }
        }
    }

    // Paint live in-progress mark
    if let Some(stroke) = &state.active_stroke {
        let color = ink_color_from_hex(&stroke.color);
        let pts: Vec<Pos2> = stroke.points.iter().map(|&pt| from_norm(canvas_rect, pt)).collect();
        if pts.len() >= 2 {
            painter.add(egui::Shape::line(pts, Stroke::new(2.5, color)));
        }
    }
    if let (Some(start), Some(end)) = (state.drag_start, state.drag_current) {
        let color = state.active_ink().color;
        let a = from_norm(canvas_rect, start);
        let b = from_norm(canvas_rect, end);
        if state.tool == AnnotatorTool::Arrow {
            paint_arrow(&painter, a, b, color);
        } else if state.tool == AnnotatorTool::Box {
            let r = Rect::from_two_pos(a, b);
            painter.rect_filled(r, CornerRadius::same(4), color.gamma_multiply(0.12));
            painter.rect_stroke(r, CornerRadius::same(4), Stroke::new(2.0, color), StrokeKind::Inside);
        }
    }

    // Inline pin callout editor for active pin
    let pin_indices: Vec<usize> = state
        .entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| matches!(e, AnnotationEntry::Pin(_)).then_some(i))
        .collect();
    if !pin_indices.is_empty() {
        ui.add_space(8.0);
        let active_idx = state
            .selected_pin
            .filter(|i| pin_indices.contains(i))
            .unwrap_or(*pin_indices.last().unwrap());
        state.selected_pin = Some(active_idx);

        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("Pin notes:")
                    .font(ui_font(Weight::Medium, 12.0))
                    .color(p.foreground_muted),
            );
            for &idx in &pin_indices {
                if let AnnotationEntry::Pin(pin) = &state.entries[idx] {
                    let on = state.selected_pin == Some(idx);
                    if tool_chip(ui, p, None, &format!("#{}", pin.number), on, "Edit pin callout").clicked() {
                        state.selected_pin = Some(idx);
                    }
                }
            }
        });
        if let Some(AnnotationEntry::Pin(pin)) = state.entries.get_mut(active_idx) {
            ui.add_space(4.0);
            let field_w = ui.available_width().min(420.0).max(160.0);
            let field_resp = text_field(
                ui,
                p,
                ("visual_ask_pin_note", request_id, pin.number),
                &mut pin.note,
                &format!("Callout note for pin #{}…", pin.number),
                field_w,
                FieldStyle::default(),
            );
            if field_resp.changed() {
                action = WidgetAction::Changed;
            }
        }
    }

    // Footer summary + Submit / Cancel
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        badge(
            ui,
            p,
            Tone::Neutral,
            &format!("{} mark{}", state.entries.len(), if state.entries.len() == 1 { "" } else { "s" }),
        );
        ui.label(
            egui::RichText::new("Normalized [0.0..1.0]")
                .font(ui_mono(11.0))
                .color(p.foreground_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if TextButton::new(ButtonKind::Primary, submit_label)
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
