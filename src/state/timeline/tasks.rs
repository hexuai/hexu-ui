use crate::protocol::{TodoItem, ToolCallDetail};
use serde_json::Value;
use std::collections::HashMap;

/// Normalized status of a task item in the Explorer Tasks tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TaskStatus {
    InProgress,
    Pending,
    Completed,
    Failed,
    Skipped,
}

impl TaskStatus {
    pub(crate) fn from_todo(item: &TodoItem) -> Self {
        if let Some(raw) = item.status.as_deref() {
            match raw.trim().to_ascii_lowercase().as_str() {
                "completed" | "done" => return Self::Completed,
                "in_progress" | "in-progress" | "inprogress" | "running" | "active" | "working" => {
                    return Self::InProgress;
                }
                "failed" | "error" => return Self::Failed,
                "skipped" | "cancelled" | "canceled" | "dismissed" => return Self::Skipped,
                "pending" | "open" | "todo" | "queued" | "draft" => {
                    return if item.completed {
                        Self::Completed
                    } else {
                        Self::Pending
                    };
                }
                _ => {}
            }
        }
        if item.completed {
            Self::Completed
        } else {
            Self::Pending
        }
    }

    pub(crate) const fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::InProgress)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskToolKind {
    TodoWrite,
    UpdateSteps,
    UpdatePlan,
    TaskCreate,
    TaskUpdate,
    TaskList,
}

fn classify_task_tool(name: &str) -> Option<TaskToolKind> {
    let trimmed = name.trim();
    if trimmed.len() < 8 {
        return None;
    }
    let first = trimmed.as_bytes()[0];
    if !matches!(first, b't' | b'T' | b'u' | b'U') {
        return None;
    }
    let mut normalized = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            normalized.push(ch.to_ascii_lowercase());
        }
    }
    match normalized.as_str() {
        "todowrite" => Some(TaskToolKind::TodoWrite),
        "updatesteps" => Some(TaskToolKind::UpdateSteps),
        "updateplan" => Some(TaskToolKind::UpdatePlan),
        "taskcreate" => Some(TaskToolKind::TaskCreate),
        "taskupdate" => Some(TaskToolKind::TaskUpdate),
        "tasklist" => Some(TaskToolKind::TaskList),
        _ => None,
    }
}

/// Returns whether a timeline tool call name represents a task/checklist mutation.
pub(in crate::state) fn is_task_tool_name(name: &str) -> bool {
    classify_task_tool(name).is_some()
}

/// Incrementally extracted task state from timeline tool calls (`TodoWrite`, `update_steps`,
/// `update_plan`, `TaskCreate`, `TaskUpdate`, `TaskList`).
#[derive(Clone, Debug, Default)]
pub(super) struct ExtractedTaskState {
    latest_row: Option<usize>,
    items: Vec<TodoItem>,
    ids: Vec<Option<String>>,
    /// Maps `call_id` of a `TaskCreate` call to its task id so streaming result updates stay idempotent.
    created_by_call: HashMap<String, String>,
    next_auto_id: usize,
}

impl ExtractedTaskState {
    pub(super) fn clear(&mut self) {
        self.latest_row = None;
        self.items.clear();
        self.ids.clear();
        self.created_by_call.clear();
        self.next_auto_id = 0;
    }

    pub(super) fn latest(&self) -> Option<(usize, &[TodoItem])> {
        let row = self.latest_row?;
        (!self.items.is_empty()).then_some((row, self.items.as_slice()))
    }

    /// Updates extracted task state from a tool call at `row_idx`.
    /// Returns true if the extracted checklist changed.
    pub(super) fn observe_tool_call(
        &mut self,
        row_idx: usize,
        call_id: &str,
        name: &str,
        detail: Option<&ToolCallDetail>,
    ) -> bool {
        let Some(kind) = classify_task_tool(name) else {
            return false;
        };
        let Some(detail) = detail else {
            return false;
        };
        let input_text = detail.input.as_ref().map(|i| i.text.as_str()).unwrap_or("");
        let output_text = detail.output.as_deref().unwrap_or("");
        match kind {
            TaskToolKind::TodoWrite => {
                let Some(parsed) = parse_snapshot_array(input_text, "todos", SnapshotSchema::Todo) else {
                    return false;
                };
                self.replace_snapshot(row_idx, parsed);
                true
            }
            TaskToolKind::UpdateSteps => {
                let Some(parsed) = parse_snapshot_array(input_text, "steps", SnapshotSchema::Steps) else {
                    return false;
                };
                self.replace_snapshot(row_idx, parsed);
                true
            }
            TaskToolKind::UpdatePlan => {
                let Some(parsed) = parse_snapshot_array(input_text, "plan", SnapshotSchema::Plan) else {
                    return false;
                };
                self.replace_snapshot(row_idx, parsed);
                true
            }
            TaskToolKind::TaskList => {
                let Some(parsed) = parse_snapshot_array(output_text, "tasks", SnapshotSchema::Todo)
                    .or_else(|| parse_snapshot_array(input_text, "tasks", SnapshotSchema::Todo))
                else {
                    return false;
                };
                self.replace_snapshot(row_idx, parsed);
                true
            }
            TaskToolKind::TaskCreate => self.apply_task_create(row_idx, call_id, input_text, output_text),
            TaskToolKind::TaskUpdate => self.apply_task_update(row_idx, input_text, output_text),
        }
    }

    fn replace_snapshot(&mut self, row_idx: usize, entries: Vec<(Option<String>, TodoItem)>) {
        self.items.clear();
        self.ids.clear();
        self.created_by_call.clear();
        for (id, item) in entries {
            self.ids.push(id);
            self.items.push(item);
        }
        self.latest_row = Some(row_idx);
    }

    fn apply_task_create(
        &mut self,
        row_idx: usize,
        call_id: &str,
        input_text: &str,
        output_text: &str,
    ) -> bool {
        let in_fields = extract_fields(input_text);
        let out_fields = extract_fields(output_text);
        let text = first_field(&out_fields, &["subject", "title", "text", "content"])
            .or_else(|| first_field(&in_fields, &["subject", "title", "text", "content"]));
        let Some(text) = text else {
            return false;
        };
        let status = first_field(&out_fields, &["status"])
            .or_else(|| first_field(&in_fields, &["status"]))
            .unwrap_or_else(|| "pending".to_owned());
        let completed = matches!(status.to_ascii_lowercase().as_str(), "completed" | "done");
        let explicit_id = first_field(&out_fields, &["id", "taskId", "task_id"])
            .or_else(|| first_field(&in_fields, &["id", "taskId", "task_id"]));
        let existing_id = (!call_id.is_empty())
            .then(|| self.created_by_call.get(call_id).cloned())
            .flatten();

        let id = if let Some(explicit) = explicit_id {
            if let Some(prev) = existing_id
                && let Some(pos) = self.find_id_index(&prev)
            {
                self.ids[pos] = Some(explicit.clone());
                self.items[pos] = TodoItem {
                    text,
                    completed,
                    status: Some(status),
                };
                if !call_id.is_empty() {
                    self.created_by_call.insert(call_id.to_owned(), explicit);
                }
                self.latest_row = Some(self.latest_row.map_or(row_idx, |prev| prev.max(row_idx)));
                return true;
            }
            explicit
        } else if let Some(prev) = existing_id {
            if let Some(pos) = self.find_id_index(&prev) {
                self.items[pos] = TodoItem {
                    text,
                    completed,
                    status: Some(status),
                };
                self.latest_row = Some(self.latest_row.map_or(row_idx, |prev| prev.max(row_idx)));
                return true;
            }
            prev
        } else {
            self.next_auto_id += 1;
            self.next_auto_id.to_string()
        };

        if let Some(pos) = self.find_id_index(&id) {
            self.items[pos] = TodoItem {
                text,
                completed,
                status: Some(status),
            };
        } else {
            self.ids.push(Some(id.clone()));
            self.items.push(TodoItem {
                text,
                completed,
                status: Some(status),
            });
        }
        if !call_id.is_empty() {
            self.created_by_call.insert(call_id.to_owned(), id);
        }
        self.latest_row = Some(self.latest_row.map_or(row_idx, |prev| prev.max(row_idx)));
        true
    }

    fn apply_task_update(&mut self, row_idx: usize, input_text: &str, output_text: &str) -> bool {
        let in_fields = extract_fields(input_text);
        let out_fields = extract_fields(output_text);
        let target_id = first_field(&in_fields, &["taskId", "task_id", "id"])
            .or_else(|| first_field(&out_fields, &["taskId", "task_id", "id"]));
        let Some(target_id) = target_id else {
            return false;
        };
        let status = first_field(&in_fields, &["status"])
            .or_else(|| first_field(&out_fields, &["status"]));
        let text = first_field(&in_fields, &["subject", "title", "text", "content"])
            .or_else(|| first_field(&out_fields, &["subject", "title", "text", "content"]));
        let pos = self.find_id_index(&target_id).or_else(|| {
            let num = target_id.parse::<usize>().ok()?;
            num.checked_sub(1).filter(|&idx| idx < self.items.len())
        });
        let Some(pos) = pos else {
            // If an update arrives before create was observed in a truncated timeline tail,
            // record it when it carries a title and is not deleted.
            if let Some(text) = text
                && status.as_deref() != Some("deleted")
            {
                let st = status.unwrap_or_else(|| "pending".to_owned());
                let completed = matches!(st.to_ascii_lowercase().as_str(), "completed" | "done");
                self.ids.push(Some(target_id));
                self.items.push(TodoItem {
                    text,
                    completed,
                    status: Some(st),
                });
                self.latest_row = Some(self.latest_row.map_or(row_idx, |prev| prev.max(row_idx)));
                return true;
            }
            return false;
        };
        if status.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("deleted")) {
            self.ids.remove(pos);
            self.items.remove(pos);
            self.latest_row = Some(self.latest_row.map_or(row_idx, |prev| prev.max(row_idx)));
            return true;
        }
        if let Some(text) = text {
            self.items[pos].text = text;
        }
        if let Some(status) = status {
            self.items[pos].completed =
                matches!(status.to_ascii_lowercase().as_str(), "completed" | "done");
            self.items[pos].status = Some(status);
        }
        self.latest_row = Some(self.latest_row.map_or(row_idx, |prev| prev.max(row_idx)));
        true
    }

    fn find_id_index(&self, target: &str) -> Option<usize> {
        self.ids.iter().position(|id| id.as_deref() == Some(target))
    }
}

#[derive(Clone, Copy)]
enum SnapshotSchema {
    Todo,
    Steps,
    Plan,
}

fn parse_snapshot_array(
    text: &str,
    key: &str,
    schema: SnapshotSchema,
) -> Option<Vec<(Option<String>, TodoItem)>> {
    let array = extract_json_array_for_key(text, key)?;
    let mut out = Vec::with_capacity(array.len());
    for entry in array {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let status_raw = obj
            .get("status")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if status_raw
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("deleted"))
        {
            continue;
        }
        let completed_flag = obj.get("completed").and_then(Value::as_bool).unwrap_or(false);
        let status_done = status_raw
            .as_deref()
            .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "completed" | "done"));
        let status_active = status_raw
            .as_deref()
            .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "in_progress" | "in-progress" | "running"));

        let active_form = obj
            .get("activeForm")
            .or_else(|| obj.get("active_form"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let base_text = match schema {
            SnapshotSchema::Todo => obj
                .get("content")
                .or_else(|| obj.get("subject"))
                .or_else(|| obj.get("text"))
                .or_else(|| obj.get("title")),
            SnapshotSchema::Steps => obj
                .get("title")
                .or_else(|| obj.get("text"))
                .or_else(|| obj.get("step"))
                .or_else(|| obj.get("content")),
            SnapshotSchema::Plan => obj
                .get("step")
                .or_else(|| obj.get("title"))
                .or_else(|| obj.get("text"))
                .or_else(|| obj.get("content")),
        }
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

        let text = if status_active {
            active_form.or(base_text)
        } else {
            base_text.or(active_form)
        };
        let Some(text) = text else {
            continue;
        };
        let id = obj
            .get("id")
            .or_else(|| obj.get("taskId"))
            .or_else(|| obj.get("task_id"))
            .and_then(json_scalar_string);
        out.push((
            id,
            TodoItem {
                text: text.to_owned(),
                completed: completed_flag || status_done,
                status: status_raw,
            },
        ));
    }
    Some(out)
}

fn json_scalar_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn extract_json_array_for_key(text: &str, key: &str) -> Option<Vec<Value>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        if let Some(arr) = value.get(key).and_then(Value::as_array) {
            return Some(arr.clone());
        }
        if let Some(arr) = value.as_array() {
            return Some(arr.clone());
        }
    }
    let prefix = format!("{key}:");
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix(&prefix) {
            let start_in_rest = rest.find('[')?;
            let array_start = offset + prefix.len() + start_in_rest;
            let slice = extract_balanced_json_array(&text[array_start..])?;
            return serde_json::from_str::<Vec<Value>>(slice).ok();
        }
        offset += line.len();
    }
    None
}

fn extract_balanced_json_array(input: &str) -> Option<&str> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (idx, ch) in input.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '[' => depth += 1,
            ']' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(&input[..=idx]);
                }
            }
            _ => {}
        }
    }
    None
}

fn extract_fields(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return map;
    }
    if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) {
        collect_json_object_fields(&obj, &mut map);
        return map;
    }
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.is_empty() || val.is_empty() {
                continue;
            }
            if val.starts_with('{')
                && let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(val)
            {
                collect_json_object_fields(&obj, &mut map);
                continue;
            }
            map.insert(key.to_owned(), val.to_owned());
        }
    }
    map
}

fn collect_json_object_fields(
    obj: &serde_json::Map<String, Value>,
    out: &mut HashMap<String, String>,
) {
    for (k, v) in obj {
        if let Some(s) = json_scalar_string(v) {
            out.insert(k.clone(), s);
        } else if let Value::Object(inner) = v {
            for (ik, iv) in inner {
                if let Some(s) = json_scalar_string(iv) {
                    out.entry(ik.clone()).or_insert(s);
                }
            }
        }
    }
}

fn first_field(fields: &HashMap<String, String>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| fields.get(*k))
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{TimelineItem, ToolInput};
    use crate::state::AgentTimeline;
    use crate::state::test_support::todo;

    fn tool_call_detail(input: Value, output: Option<&str>) -> ToolCallDetail {
        ToolCallDetail {
            kind: "unknown".to_owned(),
            input: Some(ToolInput::from(input)),
            output: output.map(str::to_owned),
            ..Default::default()
        }
    }

    #[test]
    fn extracts_tasks_from_todowrite_update_steps_and_update_plan() {
        let mut extracted = ExtractedTaskState::default();

        // TodoWrite (formatted via ToolInput::from -> readable())
        let todo_detail = tool_call_detail(
            serde_json::json!({
                "todos": [
                    { "content": "Read files", "status": "completed" },
                    { "content": "Edit explorer", "activeForm": "Editing explorer", "status": "in_progress" },
                    { "content": "Run tests", "status": "pending" }
                ]
            }),
            None,
        );
        assert!(extracted.observe_tool_call(1, "c1", "Todo write", Some(&todo_detail)));
        let (row, items) = extracted.latest().expect("TodoWrite extracted");
        assert_eq!(row, 1);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].text, "Read files");
        assert!(items[0].is_done());
        assert_eq!(items[1].text, "Editing explorer");
        assert_eq!(TaskStatus::from_todo(&items[1]), TaskStatus::InProgress);
        assert_eq!(items[2].text, "Run tests");

        // Antigravity update_steps
        let steps_detail = tool_call_detail(
            serde_json::json!({
                "steps": [
                    { "title": "Clone repo", "status": "done" },
                    { "title": "Add Tasks tab", "status": "in_progress" },
                    { "title": "Skip old step", "status": "skipped" },
                    { "title": "Broken check", "status": "failed" }
                ]
            }),
            None,
        );
        assert!(extracted.observe_tool_call(3, "c2", "Update steps", Some(&steps_detail)));
        let (row, items) = extracted.latest().expect("update_steps extracted");
        assert_eq!(row, 3);
        assert_eq!(items.len(), 4);
        assert_eq!(TaskStatus::from_todo(&items[0]), TaskStatus::Completed);
        assert_eq!(TaskStatus::from_todo(&items[1]), TaskStatus::InProgress);
        assert_eq!(TaskStatus::from_todo(&items[2]), TaskStatus::Skipped);
        assert_eq!(TaskStatus::from_todo(&items[3]), TaskStatus::Failed);

        // Codex update_plan
        let plan_detail = tool_call_detail(
            serde_json::json!({
                "plan": [
                    { "step": "Step one", "status": "completed" },
                    { "step": "Step two", "status": "pending" }
                ]
            }),
            None,
        );
        assert!(extracted.observe_tool_call(5, "c3", "Update plan", Some(&plan_detail)));
        let (row, items) = extracted.latest().expect("update_plan extracted");
        assert_eq!(row, 5);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].text, "Step one");
        assert_eq!(items[1].text, "Step two");
    }

    #[test]
    fn extracts_incremental_task_create_and_task_update_calls() {
        let mut extracted = ExtractedTaskState::default();

        let create_1 = tool_call_detail(
            serde_json::json!({ "subject": "Build parser" }),
            Some(r#"{"task":{"id":"10","subject":"Build parser"}}"#),
        );
        assert!(extracted.observe_tool_call(1, "call-1", "Task create", Some(&create_1)));
        // Idempotent re-observation of the same call_id updates rather than duplicates.
        assert!(extracted.observe_tool_call(1, "call-1", "Task create", Some(&create_1)));
        assert_eq!(extracted.latest().unwrap().1.len(), 1);

        let create_2 = tool_call_detail(
            serde_json::json!({ "subject": "Write tests" }),
            Some(r#"{"task":{"id":"11","subject":"Write tests"}}"#),
        );
        assert!(extracted.observe_tool_call(2, "call-2", "Task create", Some(&create_2)));
        assert_eq!(extracted.latest().unwrap().1.len(), 2);

        let update_1 = tool_call_detail(
            serde_json::json!({ "taskId": "10", "status": "completed" }),
            None,
        );
        assert!(extracted.observe_tool_call(3, "call-3", "Task update", Some(&update_1)));
        let items = extracted.latest().unwrap().1;
        assert_eq!(TaskStatus::from_todo(&items[0]), TaskStatus::Completed);
        assert_eq!(TaskStatus::from_todo(&items[1]), TaskStatus::Pending);

        let delete_2 = tool_call_detail(
            serde_json::json!({ "taskId": "11", "status": "deleted" }),
            None,
        );
        assert!(extracted.observe_tool_call(4, "call-4", "Task update", Some(&delete_2)));
        let items = extracted.latest().unwrap().1;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "Build parser");
    }

    #[test]
    fn timeline_prefers_newer_between_todo_item_and_task_tool_call() {
        let mut tl = AgentTimeline::new("a1");
        tl.push_item(
            TimelineItem::Todo {
                items: vec![todo("Initial todo", Some("pending"), false)],
            },
            "2026-12-30T00:00:00Z",
            Some(1),
        );
        assert_eq!(tl.task_items().len(), 1);
        assert_eq!(tl.task_items()[0].text, "Initial todo");

        tl.push_item(
            TimelineItem::ToolCall {
                call_id: "call-steps".into(),
                name: "update_steps".into(),
                mcp: None,
                status: "completed".into(),
                error: None,
                detail: Some(tool_call_detail(
                    serde_json::json!({
                        "steps": [
                            { "title": "Step A", "status": "done" },
                            { "title": "Step B", "status": "in_progress" }
                        ]
                    }),
                    None,
                )),
                metadata: None,
            },
            "2026-12-30T00:01:00Z",
            Some(2),
        );
        assert_eq!(tl.task_items().len(), 2);
        assert_eq!(tl.task_items()[1].text, "Step B");

        tl.push_item(
            TimelineItem::Todo {
                items: vec![todo("Canonical todo wins", Some("completed"), true)],
            },
            "2026-12-30T00:02:00Z",
            Some(3),
        );
        assert_eq!(tl.task_items().len(), 1);
        assert_eq!(tl.task_items()[0].text, "Canonical todo wins");
    }
}
