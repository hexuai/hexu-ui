use super::*;
use crate::client::{DaemonClientHandle, DaemonEvent, TimelinePage, UiCommand};
use crate::protocol::{AgentSnapshot, TimelineEntryPayload, TimelineItem, UploadedImage};
use crate::state::{AgentEntry, AgentTimeline};
use egui::{Pos2, Rect, vec2};
use tokio::sync::mpsc::UnboundedReceiver;

const TAB: &str = "prefetch-test-tab";

fn mock() -> (
    egui::Context,
    AppState,
    UnboundedReceiver<UiCommand>,
    crossbeam_channel::Sender<DaemonEvent>,
) {
    let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
    let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
    state.connection = ConnectionState::Connected(Default::default());
    state.config.animate_interface = false;
    state.show_left_sidebar = false;
    state.show_right_explorer = false;
    let snapshot = AgentSnapshot {
        id: TAB.into(),
        cwd: "/prefetch".into(),
        status: "idle".into(),
        ..Default::default()
    };
    state
        .agents
        .insert(TAB.into(), AgentEntry::from_snapshot(snapshot, None));
    state.open_tabs.push(TAB.into());
    (ctx, state, sent, events)
}

fn entry(seq: u64, item: TimelineItem) -> TimelineEntryPayload {
    TimelineEntryPayload {
        item,
        seq_start: seq,
        seq_end: seq,
        timestamp: String::new(),
        provider: String::new(),
        turn_id: None,
        turn_metrics: Vec::new(),
    }
}

fn assistant(text: &str) -> TimelineItem {
    TimelineItem::AssistantMessage {
        text: text.into(),
        message_id: None,
    }
}

fn user(seq: u64, text: &str, paths: impl IntoIterator<Item = String>) -> TimelineEntryPayload {
    entry(
        seq,
        TimelineItem::UserMessage {
            text: text.into(),
            message_id: None,
            client_message_id: None,
            images: paths
                .into_iter()
                .map(|path| UploadedImage {
                    id: path.clone(),
                    path,
                    ..Default::default()
                })
                .collect(),
        },
    )
}

fn deliver_history(events: &crossbeam_channel::Sender<DaemonEvent>, page: TimelinePage) {
    let prepared = Some(Box::new(AgentTimeline::build_prepared(TAB, page.clone())));
    events
        .send(DaemonEvent::TimelineLoaded {
            agent_id: TAB.into(),
            page,
            prepared,
        })
        .unwrap();
}

fn paths(sent: &mut UnboundedReceiver<UiCommand>) -> Vec<String> {
    std::iter::from_fn(|| sent.try_recv().ok())
        .filter_map(|cmd| match cmd {
            UiCommand::FetchUploadedImage { path } => Some(path),
            _ => None,
        })
        .collect()
}

fn raw(time: f64, width: f32) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 820.0))),
        time: Some(time),
        ..Default::default()
    }
}

fn tick(ctx: &egui::Context, state: &mut AppState, tab: Option<&str>, time: f64, width: f32) {
    ctx.run_ui(raw(time, width), |ui| {
        state.prefetch_hovered_tab_at(ui.ctx(), tab, time);
    })
    .textures_delta
    .clear();
}

#[test]
fn prefetch_debounces_history_and_warms_only_the_bottom_slice_when_it_arrives() {
    let (ctx, mut state, mut sent, events) = mock();
    let selected = state.selected_agent_id.clone();
    tick(&ctx, &mut state, Some(TAB), 1.00, 1280.0);
    tick(&ctx, &mut state, Some(TAB), 1.04, 1280.0);
    assert!(sent.try_recv().is_err());
    tick(&ctx, &mut state, Some(TAB), 1.06, 1280.0);
    assert!(
        matches!(sent.try_recv(), Ok(UiCommand::FetchTimeline { agent_id, limit: 100, hover: true, .. }) if agent_id == TAB)
    );
    tick(&ctx, &mut state, Some(TAB), 1.12, 1280.0);
    assert!(sent.try_recv().is_err());

    let mut entries = vec![entry(1, assistant("![offscreen](old.png)"))];
    entries.extend((2..=80).map(|n| user(n, &n.to_string(), [])));
    entries.push(entry(81, assistant("![chart](chart.png)")));
    entries.push(user(
        82,
        "![diagram](diagram.png)",
        ["/prefetch/attachment.png".into()],
    ));
    deliver_history(
        &events,
        TimelinePage {
            entries,
            ..Default::default()
        },
    );
    state.drain_daemon_events(&ctx);
    tick(&ctx, &mut state, Some(TAB), 1.13, 1280.0);
    media::wait_for_tab_image_worker();
    tick(&ctx, &mut state, Some(TAB), 1.14, 1280.0);
    assert_eq!(
        paths(&mut sent),
        [
            "/prefetch/attachment.png",
            "/prefetch/diagram.png",
            "/prefetch/chart.png"
        ]
    );
    assert_eq!(state.selected_agent_id, selected);
}

#[test]
fn prefetch_sweeping_across_tabs_does_zero_work() {
    let (ctx, mut state, mut sent, _) = mock();
    for n in 0..40 {
        tick(
            &ctx,
            &mut state,
            Some(&format!("tab-{n}")),
            1.0 + f64::from(n) * 0.01,
            1280.0,
        );
    }
    tick(&ctx, &mut state, None, 1.40, 1280.0);
    tick(&ctx, &mut state, None, 1.60, 1280.0);
    assert!(sent.try_recv().is_err());
    assert!(state.tab_prefetch.batches.is_empty());
    assert!(state.tab_prefetch.hover.is_none());
}

#[test]
fn prefetch_caps_images_and_reuses_the_revision_and_viewport_key() {
    let (ctx, mut state, mut sent, events) = mock();
    tick(&ctx, &mut state, Some(TAB), 1.00, 1280.0);
    tick(&ctx, &mut state, Some(TAB), 1.06, 1280.0);
    assert!(matches!(
        sent.try_recv(),
        Ok(UiCommand::FetchTimeline { .. })
    ));
    let photos = (0..100).map(|n| format!("/prefetch/{n}.png"));
    deliver_history(
        &events,
        TimelinePage {
            entries: vec![user(1, "Photos", photos)],
            ..Default::default()
        },
    );
    state.drain_daemon_events(&ctx);
    tick(&ctx, &mut state, Some(TAB), 1.07, 1280.0);
    media::wait_for_tab_image_worker();
    tick(&ctx, &mut state, Some(TAB), 1.08, 1280.0);
    assert_eq!(
        paths(&mut sent),
        (0..8)
            .map(|n| format!("/prefetch/{n}.png"))
            .collect::<Vec<_>>()
    );
    for n in 0..8 {
        events
            .send(DaemonEvent::UploadedImageLoaded {
                path: format!("/prefetch/{n}.png"),
                bytes: None,
                error: Some("test image unavailable".into()),
            })
            .unwrap();
    }
    state.drain_daemon_events(&ctx);
    tick(&ctx, &mut state, Some(TAB), 1.20, 1280.0);
    assert!(state.tab_prefetch.batches[0].pending.is_empty());

    state.remote_images.clear();
    tick(&ctx, &mut state, Some(TAB), 1.30, 1280.0);
    tick(&ctx, &mut state, None, 1.40, 1280.0);
    tick(&ctx, &mut state, Some(TAB), 1.50, 1280.0);
    tick(&ctx, &mut state, Some(TAB), 1.56, 1280.0);
    assert!(
        state
            .tab_prefetch
            .batches
            .iter()
            .all(|batch| batch.preparing.is_none())
    );
    assert!(sent.try_recv().is_err());

    // Keep both new jobs pending even if the worker would finish before try_recv.
    let _hold = media::hold_tab_image_worker();
    tick(&ctx, &mut state, Some(TAB), 1.60, 1400.0);
    assert_eq!(state.tab_prefetch.batches.len(), 2);
    assert!(
        state
            .tab_prefetch
            .batches
            .back()
            .unwrap()
            .preparing
            .is_some()
    );
    state
        .timelines
        .get_mut(TAB)
        .unwrap()
        .push_item(assistant("![new](new.png)"), "", Some(2));
    tick(&ctx, &mut state, Some(TAB), 1.61, 1400.0);
    assert_eq!(state.tab_prefetch.batches.len(), 3);
    assert!(
        state
            .tab_prefetch
            .batches
            .back()
            .unwrap()
            .preparing
            .is_some()
    );
}

#[test]
fn prefetch_raster_sizes_hold_on_the_first_frame_after_switching() {
    let (ctx, mut state, mut sent, events) = mock();
    tick(&ctx, &mut state, Some(TAB), 1.00, 1280.0);
    tick(&ctx, &mut state, Some(TAB), 1.06, 1280.0);
    assert!(matches!(
        sent.try_recv(),
        Ok(UiCommand::FetchTimeline { .. })
    ));
    deliver_history(
        &events,
        TimelinePage {
            entries: vec![
                entry(1, assistant("![wide](wide.png)")),
                user(2, "Attached", ["/prefetch/file.png".into()]),
            ],
            ..Default::default()
        },
    );
    state.drain_daemon_events(&ctx);
    tick(&ctx, &mut state, Some(TAB), 1.07, 1280.0);
    media::wait_for_tab_image_worker();
    tick(&ctx, &mut state, Some(TAB), 1.08, 1280.0);
    let images = paths(&mut sent);
    assert_eq!(images, ["/prefetch/file.png", "/prefetch/wide.png"]);

    let mut png = Vec::new();
    image::RgbaImage::from_pixel(640, 64, image::Rgba([10, 20, 30, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    for path in images {
        events
            .send(DaemonEvent::UploadedImageLoaded {
                path,
                bytes: Some(png.clone()),
                error: None,
            })
            .unwrap();
    }
    state.drain_daemon_events(&ctx);
    tick(&ctx, &mut state, Some(TAB), 1.09, 1280.0);
    media::wait_for_tab_image_worker();

    let super::super::RemoteImageState::Loaded(_, revision) =
        state.remote_images["/prefetch/wide.png"]
    else {
        panic!("expected markdown image bytes");
    };
    let super::super::RemoteImageState::Loaded(bytes, _) =
        &state.remote_images["/prefetch/file.png"]
    else {
        panic!("expected attachment bytes");
    };
    let TimelineRowKind::User { images, .. } = &state.timelines[TAB].rows[1].kind else {
        panic!("expected attachment row");
    };
    let (attachment_uri, _) = images[0].load_source(Some(bytes)).unwrap();
    assert_eq!(
        media::tab_preview_natural(&ctx, &format!("bytes://timeline-{revision}.png"), None),
        Some(vec2(640.0, 64.0))
    );
    assert_eq!(
        media::tab_preview_natural(&ctx, &attachment_uri, Some(1)),
        Some(vec2(640.0, 64.0))
    );

    state.select_agent(TAB.into());
    let mut paint = |time| {
        ctx.run_ui(raw(time, 1280.0), |ui| {
            crate::ui::render_app(ui, &mut state)
        })
        .textures_delta
        .clear();
        state.timelines[TAB]
            .rows
            .iter()
            .map(|row| row.last_height)
            .collect::<Vec<_>>()
    };
    let first = paint(1.10);
    assert_eq!(first.len(), 2);
    assert!(first.iter().all(|&h| h > 0.0));
    media::wait_for_tab_image_worker();
    let _ = paint(1.11);
    assert_eq!(first, paint(1.12));
}

#[test]
fn prefetch_cache_bounds_entries_and_keys_by_scale() {
    let (ctx, mut state, _, _) = mock();
    let mut timeline = AgentTimeline::new(TAB);
    timeline.loaded = true;
    state.timelines.insert(TAB.into(), timeline);

    tick(&ctx, &mut state, Some(TAB), 1.00, 1280.0);
    tick(&ctx, &mut state, Some(TAB), 1.06, 1280.0);
    assert_eq!(state.tab_prefetch.batches.len(), 1);
    let scale = state.tab_prefetch.batches[0].viewport.scale;
    ctx.set_zoom_factor(1.25);
    tick(&ctx, &mut state, Some(TAB), 1.07, 1280.0);
    assert_eq!(state.tab_prefetch.batches.len(), 2);
    assert_ne!(state.tab_prefetch.batches[1].viewport.scale, scale);

    for n in 0..WARMED_TABS * 2 {
        tick(
            &ctx,
            &mut state,
            Some(TAB),
            2.0 + n as f64,
            1400.0 + n as f32 * 8.0,
        );
    }
    assert_eq!(state.tab_prefetch.batches.len(), WARMED_TABS);
    assert!(
        state
            .tab_prefetch
            .batches
            .iter()
            .all(|batch| batch.viewport.scale != scale)
    );
}
