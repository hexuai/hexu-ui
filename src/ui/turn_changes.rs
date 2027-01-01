//! File changes recorded in tool results, scoped to a single conversation turn.
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use egui::{Context, Id, Ui};

use crate::diff_cache::unified_diff_lines;
use crate::icons::Icon;
use crate::local_diff::parse_unified_patch;
use crate::protocol::{ParsedDiffFile, ToolCallDetail};
use crate::state::{TimelineRow, TimelineRowKind};
use crate::theme::Palette;

use super::widgets::{ButtonKind, TextButton};

const PREVIEW: &str = "turn_change_preview";
static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub(super) struct Preview {
    pub(super) file: Arc<ParsedDiffFile>,
    pub(super) revision: u64,
}

pub(super) fn preview(ctx: &Context) -> Option<Preview> {
    ctx.data(|data| data.get_temp(Id::new(PREVIEW)))
}

pub(super) fn close(ctx: &Context) {
    ctx.data_mut(|data| data.remove::<Preview>(Id::new(PREVIEW)));
}

fn open(ctx: &Context, file: ParsedDiffFile) {
    let revision = NEXT_REVISION.fetch_add(1, Ordering::Relaxed);
    ctx.data_mut(|data| {
        data.insert_temp(
            Id::new(PREVIEW),
            Preview {
                file: Arc::new(file),
                revision,
            },
        );
    });
    ctx.request_repaint();
}

fn recorded_edit(row: &TimelineRow) -> Option<(&str, &ToolCallDetail)> {
    let TimelineRowKind::ToolCall {
        status,
        error: None,
        detail: Some(detail),
        ..
    } = &row.kind
    else {
        return None;
    };
    if status != "completed"
        || detail.exit_code.is_some_and(|code| code != 0)
        || !matches!(detail.kind.as_str(), "edit" | "write")
    {
        return None;
    }
    let path = detail.file_path.as_deref().or(detail.path.as_deref())?;
    (!path.trim().is_empty()).then_some((path, detail))
}

fn file_diff(path: &str, edits: &[&ToolCallDetail]) -> ParsedDiffFile {
    let mut file = ParsedDiffFile {
        path: path.into(),
        ..Default::default()
    };
    for edit in edits {
        let (hunks, binary) =
            if let Some(patch) = edit.unified_diff.as_deref().filter(|s| !s.is_empty()) {
                parse_unified_patch(patch)
            } else if let (Some(old), Some(new)) = (&edit.old_string, &edit.new_string) {
                // Old/new strings can be excerpts. Show their changes without claiming to know
                // where those excerpts started in the file.
                let mut patch = String::new();
                for line in unified_diff_lines(old, new) {
                    if line.sign != '@' {
                        patch.push(line.sign);
                    }
                    patch.push_str(&line.text);
                    patch.push('\n');
                }
                let (mut hunks, binary) = parse_unified_patch(&patch);
                for hunk in &mut hunks {
                    hunk.header = None;
                    hunk.old_start = None;
                    hunk.new_start = None;
                }
                (hunks, binary)
            } else {
                // A write can replace an existing file. Its new contents alone are insufficient
                // to reconstruct the edit.
                continue;
            };
        file.is_binary |= binary;
        for line in hunks.iter().flat_map(|hunk| &hunk.lines) {
            file.additions += u32::from(line.kind == "add");
            file.deletions += u32::from(line.kind == "remove");
        }
        file.hunks.extend(hunks);
    }
    file
}

fn relative_path<'a>(path: &'a str, cwd: &str) -> &'a str {
    let cwd = cwd.trim_end_matches(['/', '\\']);
    if cwd.is_empty() {
        return path;
    }
    path.strip_prefix(cwd)
        .and_then(|path| path.strip_prefix(['/', '\\']))
        .unwrap_or(path)
}

pub(super) fn show(ui: &mut Ui, p: &Palette, turn_id: u64, cwd: &str, rows: &[TimelineRow]) {
    let mut files = std::collections::BTreeMap::<&str, Vec<&ToolCallDetail>>::new();
    for (path, edit) in rows.iter().filter_map(recorded_edit) {
        files
            .entry(relative_path(path, cwd))
            .or_default()
            .push(edit);
    }
    if files.is_empty() {
        return;
    }

    ui.push_id(("turn_files", turn_id), |ui| {
        egui::ScrollArea::horizontal().show(ui, |ui| {
            ui.horizontal(|ui| {
                for (path, edits) in files {
                    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
                    if TextButton::new(ButtonKind::Secondary, name)
                        .icon(Icon::FileDiff)
                        .show(ui, p)
                        .on_hover_text(path)
                        .clicked()
                    {
                        open(ui.ctx(), file_diff(path, &edits));
                    }
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AgentTimeline, AppState};
    use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, Vec2};
    use serde_json::json;

    fn edit(timeline: &mut AgentTimeline, id: &str, status: &str, old: &str, new: &str) {
        let item = json!({
            "type": "tool_call",
            "callId": id,
            "name": "Edit",
            "status": status,
            "detail": {
                "type": "edit",
                "filePath": "/repo/source.txt",
                "oldString": old,
                "newString": new
            }
        });
        timeline.push_item(serde_json::from_value(item).unwrap(), "", None);
    }

    #[test]
    fn chip_opens_only_its_turn_in_both_diff_modes() {
        let ctx = Context::default();
        let mut state = AppState::new(
            "ws://127.0.0.1:0/ws".into(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        let palette = state.palette;
        let mut timeline = AgentTimeline::new("agent");
        edit(
            &mut timeline,
            "first",
            "completed",
            "first before",
            "first after",
        );
        let second = timeline.rows.len();
        edit(
            &mut timeline,
            "second",
            "completed",
            "second before",
            "second after",
        );
        edit(
            &mut timeline,
            "failed",
            "failed",
            "second after",
            "never written",
        );

        let mut frame = |events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 500.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                show(ui, &palette, 1, "/repo", &timeline.rows[..second]);
                show(ui, &palette, 2, "/repo", &timeline.rows[second..]);
                crate::ui::explorer::show_diff_popup(ui.ctx(), &mut state);
            });
            output.textures_delta.clear();
            output.shapes
        };
        let _ = frame(vec![]);
        let chips = frame(vec![]);
        let positions: Vec<_> = chips
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "source.txt" => {
                    Some(text.pos + Vec2::new(8.0, 6.0))
                }
                _ => None,
            })
            .collect();
        assert_eq!(positions.len(), 2);
        let point = positions[1];
        frame(vec![Event::PointerMoved(point)]);
        for pressed in [true, false] {
            frame(vec![Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        let active = preview(&ctx).expect("second turn diff");
        assert_eq!((active.file.additions, active.file.deletions), (1, 1));
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        use crate::diff_cache::{DiffViewMode, with_explorer_state};
        for (shortcut, mode) in [
            (Key::U, DiffViewMode::Unified),
            (Key::S, DiffViewMode::Split),
        ] {
            frame(vec![key(shortcut)]);
            with_explorer_state(Id::new("turn_diff_popup"), |view| {
                assert_eq!(view.diff_mode, mode)
            });
            let shapes = frame(vec![]);
            let texts: Vec<_> = shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text()),
                    _ => None,
                })
                .collect();
            assert!(
                texts.iter().any(|text| text.contains("second before")),
                "{texts:?}"
            );
            assert!(
                texts.iter().any(|text| text.contains("second after")),
                "{texts:?}"
            );
            assert!(
                !texts
                    .iter()
                    .any(|text| text.contains("first after") || text.contains("never written"))
            );
        }
        frame(vec![key(Key::Escape)]);
        assert!(preview(&ctx).is_none());
    }
}
