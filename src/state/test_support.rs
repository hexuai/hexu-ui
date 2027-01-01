use super::{AgentTimeline, TimelineRow, TimelineRowKind};
use crate::client::{LiveItem, TimelinePage};
use crate::protocol::{TimelineCursor, TimelineItem, TodoItem};
use serde_json::json;

pub(super) fn item(value: serde_json::Value) -> TimelineItem {
    serde_json::from_value(value).expect("timeline item")
}

pub(super) fn said(seq: u64, text: &str) -> LiveItem {
    LiveItem::new(
        item(json!({"type": "assistant_message", "text": text})),
        String::new(),
        Some(at(seq)),
    )
}

pub(super) fn at(seq: u64) -> TimelineCursor {
    TimelineCursor { epoch: "e".into(), seq }
}

/// Entries numbered from `first`, each a message with its number.
pub(super) fn page(first: u64, last: u64, is_older: bool) -> TimelinePage {
    let entry = |seq: u64| {
        json!({"seqStart": seq, "seqEnd": seq,
            "item": {"type": "user_message", "text": seq.to_string()}})
    };
    let entries = (first..=last).map(entry).collect();
    TimelinePage {
        entries: serde_json::from_value(serde_json::Value::Array(entries)).expect("entries"),
        is_older,
        start: Some(at(first)),
        end: Some(at(last)),
        has_older: first > 1,
    }
}

pub(super) fn texts(tl: &AgentTimeline) -> Vec<String> {
    let text = |row: &TimelineRow| match &row.kind {
        TimelineRowKind::User { text, .. } => text.clone(),
        TimelineRowKind::Assistant { md, .. } => md.source.clone(),
        other => format!("{other:?}"),
    };
    tl.rows.iter().map(text).collect()
}

pub(crate) fn todo(text: &str, status: Option<&str>, completed: bool) -> TodoItem {
    TodoItem {
        text: text.to_owned(),
        completed,
        status: status.map(str::to_owned),
    }
}
