use super::{press_with, raw_input, run_pass, test_ctx_and_state};
use crate::browser::LineAnchor;
use crate::state::ActiveView;
use crate::tabs_layout::{PaneContent, SplitAxis};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Shape};

fn text_position(shapes: &[egui::epaint::ClippedShape], label: &str) -> Option<Pos2> {
    fn position(shape: &Shape, label: &str) -> Option<Pos2> {
        match shape {
            Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            Shape::Vec(shapes) => shapes.iter().find_map(|shape| position(shape, label)),
            _ => None,
        }
    }
    shapes
        .iter()
        .find_map(|shape| position(&shape.shape, label))
}

#[test]
fn file_tab_renders_markdown_and_the_source_switch_applies_immediately() {
    let (ctx, mut state) = test_ctx_and_state();
    let cwd = std::env::temp_dir().join(crate::browser::new_uuid_v4());
    std::fs::create_dir(&cwd).unwrap();
    let path = cwd.join("README.md");
    std::fs::write(
        &path,
        "# Preview heading\n\n| Name | Value |\n| --- | --- |\n| Example | 42 |\n",
    )
    .unwrap();
    state.open_file_tab(cwd.to_string_lossy().into(), "README.md".into(), None);
    let id = state.active_file_tab().unwrap().to_owned();
    state.load_file_tab(&ctx, &id, false);
    crate::markdown::wait_for_file_preview_worker();

    let mut frame = |events| {
        let palette = state.palette;
        let mut out = ctx.run_ui(raw_input(events), |ui| {
            crate::ui::file_tabs::show(ui, &mut state, &palette, &id);
        });
        out.textures_delta.clear();
        out
    };
    let preview = frame(Vec::new());
    assert!(text_position(&preview.shapes, "Preview heading").is_some());
    assert!(text_position(&preview.shapes, "Example").is_some());
    let pos = text_position(&preview.shapes, "Source").unwrap();
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(vec![Event::PointerMoved(pos), button(pos, true)]);
    let source = frame(vec![button(pos, false)]);
    assert!(text_position(&source.shapes, "# Preview heading").is_some());
    let pos = text_position(&source.shapes, "Preview").unwrap();
    frame(vec![Event::PointerMoved(pos), button(pos, true)]);
    let rendered = frame(vec![button(pos, false)]);
    assert!(text_position(&rendered.shapes, "Preview heading").is_some());
    assert!(!state.file_tabs.entries[0].source);
    state.open_file_tab(
        cwd.to_string_lossy().into(),
        "README.md".into(),
        Some(LineAnchor {
            start: 3,
            end: Some(4),
        }),
    );
    assert!(state.file_tabs.entries[0].source);
    assert_eq!(state.file_tabs.loads[&id].anchor.unwrap().start, 3);
    assert_eq!(state.file_tabs.entries.len(), 1);
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(cwd).unwrap();
}

#[test]
fn file_tab_switch_split_close_reopen_and_session_restore() {
    let (ctx, mut state) = test_ctx_and_state();
    state.composer_text = "Draft stays with the agent".into();
    state.open_file_tab("/repo".into(), "README.md".into(), None);
    let id = state.active_file_tab().unwrap().to_owned();
    state.select_agent("agent-0".into());
    assert_eq!(state.composer_text, "Draft stays with the agent");
    state.split_content_tab(PaneContent::file(&id), SplitAxis::Horizontal);
    assert!(state.is_split_visible());
    let layout = state.split_layout.as_ref().unwrap();
    assert!(layout.pane_for_agent("agent-0").is_some());
    assert!(layout.pane_for_content(&PaneContent::file(&id)).is_some());

    let session = crate::session::Session::capture(&ctx, &state, Default::default());
    let session: crate::session::Session =
        serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
    let (restored_ctx, mut restored) = test_ctx_and_state();
    session.restore(&restored_ctx, &mut restored, &std::env::temp_dir());
    assert_eq!(restored.file_tabs.entries[0].id, id);
    assert_eq!(restored.split_layout, state.split_layout);

    state.focus_file_tab(&id);
    run_pass(&ctx, &mut state, press_with(Key::W, Modifiers::COMMAND));
    assert!(state.file_tabs.entries.is_empty());
    assert_eq!(state.active_view, ActiveView::Conversation);
    run_pass(
        &ctx,
        &mut state,
        press_with(Key::T, Modifiers::COMMAND | Modifiers::SHIFT),
    );
    assert_eq!(state.active_file_tab(), Some(id.as_str()));
}
