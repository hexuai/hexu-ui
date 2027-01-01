//! Agent, workspace and project data under Paseo SDK names. Missing facts can mislead compiled plugins.

use crate::protocol::{AgentSnapshot, ProjectDescriptor, WorkspaceDescriptor};
use serde_json::{Value, json};

// Use the same field expressions for comparison and serialization so new facts have a cache key.
macro_rules! facts {
    ($build:ident, $equal:ident, $row:ident: $ty:ty, { $($key:literal : $value:expr),+ $(,)? }) => {
        pub fn $build($row: &$ty) -> Value {
            json!({ $($key: $value),+ })
        }

        pub fn $equal(old: &$ty, new: &$ty) -> bool {
            true $(&& ({ let $row = old; $value } == { let $row = new; $value }))*
        }
    };
}

#[derive(PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Session<'a> {
    session_id: &'a Value,
}

#[derive(PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct BackgroundWork {
    count: usize,
    running_count: usize,
}

#[derive(PartialEq)]
enum Minute<'a> {
    Rounded(&'a str),
    Unchanged(&'a str),
}

impl serde::Serialize for Minute<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Rounded(time) => serializer.collect_str(&format_args!("{time}:00Z")),
            Self::Unchanged(time) => serializer.serialize_str(time),
        }
    }
}

fn rounded_minute(time: Option<&str>) -> Option<Minute<'_>> {
    let time = time?;
    Some(match (time.get(..16), time.ends_with('Z')) {
        (Some(minute), true) if time.len() > 17 => Minute::Rounded(minute),
        _ => Minute::Unchanged(time),
    })
}

facts!(agent, same_agent, snap: AgentSnapshot, {
    "id": &snap.id,
    "title": &snap.title,
    "status": &snap.status,
    "provider": &snap.provider,
    "model": &snap.model,
    "cwd": &snap.cwd,
    "workspaceId": &snap.workspace_id,
    "metadata": &snap.metadata,
    "persistence": snap.persistence.as_ref().and_then(|p| p.get("sessionId")).map(|session_id| Session { session_id }),
    "waitingOn": snap.waiting_on,
    "backgroundWork": snap.background_work.map(|work| BackgroundWork {
        count: work.count, running_count: work.running_count.unwrap_or(work.count),
    }),
    "background": snap.background,
    "requiresAttention": snap.requires_attention,
    "createdAt": &snap.created_at,
    "updatedAt": rounded_minute(snap.updated_at.as_deref()),
    "lastUserMessageAt": rounded_minute(snap.last_user_message_at.as_deref()),
    "archivedAt": &snap.archived_at,
});

facts!(workspace_fields, same_workspace, ws: WorkspaceDescriptor, {
    "id": &ws.id,
    "name": &ws.name,
    "title": &ws.title,
    "directory": ws.directory(),
    "workspaceDirectory": ws.directory(),
    "workspaceKind": &ws.workspace_kind,
    "projectId": &ws.project_id,
    "projectDisplayName": ws.effective_project_name(),
    "projectRootPath": &ws.project_root_path,
    "background": ws.background,
    "pinnedAt": &ws.pinned_at,
    "archivingAt": &ws.archiving_at,
    "createdAt": &ws.created_at,
    "activityAt": rounded_minute(ws.activity_at.as_deref()),
    "lastUserMessageAt": rounded_minute(ws.last_user_message_at.as_deref()),
    "gitRuntime": &ws.git_runtime,
});

pub fn workspace(ws: &WorkspaceDescriptor, status: &str) -> Value {
    let mut value = workspace_fields(ws);
    value.as_object_mut().unwrap().shift_insert(6, "status".into(), status.into());
    value
}

fn project_name(project: &ProjectDescriptor) -> &str {
    let name = project.effective_name().trim();
    let folder = || project.project_root_path.rsplit('/').find(|part| !part.is_empty());
    Some(name).filter(|name| !name.is_empty()).or_else(folder).unwrap_or(&project.project_root_path)
}

facts!(project, same_project, project: ProjectDescriptor, {
    "projectId": &project.project_id,
    "projectKey": &project.project_id,
    "projectRootPath": &project.project_root_path,
    "projectKind": &project.project_kind,
    "projectDisplayName": project_name(project),
    "displayName": project_name(project),
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_reads_what_it_needs_to_tell_used_from_unused() {
        let snap: AgentSnapshot = serde_json::from_value(json!({
            "id": "a", "provider": "claude", "status": "idle", "updatedAt": "2026-12-28T00:01:02.345Z",
            "persistence": { "sessionId": "s", "secret": "x" }, "backgroundWork": { "count": 2 }
        }))
        .unwrap();
        let fact = agent(&snap);
        assert_eq!(json!({ "sessionId": "s" }), fact["persistence"]);
        assert_eq!("2026-12-28T00:01:00Z", fact["updatedAt"]);
        assert_eq!(2, fact["backgroundWork"]["runningCount"]);
        assert_eq!(Value::Null, fact["archivedAt"]);

        let ws: WorkspaceDescriptor = serde_json::from_value(json!({
            "id": "w", "name": "main", "projectId": "p", "projectDisplayName": "web",
            "gitRuntime": { "isPaseoOwnedWorktree": true, "isDirty": null }
        }))
        .unwrap();
        let fact = workspace(&ws, "idle");
        assert_eq!(("p", "web"), (fact["projectId"].as_str().unwrap(), fact["projectDisplayName"].as_str().unwrap()));
        assert_eq!(json!({ "isPaseoOwnedWorktree": true, "isDirty": null }), fact["gitRuntime"]);
    }

    #[test]
    fn a_time_loses_only_its_seconds() {
        assert_eq!(json!("2026-12-28T00:01:00Z"), json!(rounded_minute(Some("2026-12-28T00:01:59Z"))));
        assert_eq!(json!("2026-12-28T00:01:59+08:00"), json!(rounded_minute(Some("2026-12-28T00:01:59+08:00"))));
        assert_eq!(json!("é"), json!(rounded_minute(Some("é"))));
        assert!(rounded_minute(None).is_none());
    }
}
