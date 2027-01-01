//! Agent, workspace and project data under Paseo SDK names. Missing facts can mislead compiled plugins.

use crate::protocol::{AgentSnapshot, ProjectDescriptor, WorkspaceDescriptor};
use serde_json::{Value, json};

/// A time without its seconds. Every new value runs the plugins again, and a working agent changes
/// its time all the while.
fn minute(time: Option<&str>) -> Option<String> {
    let time = time?;
    match (time.get(..16), time.ends_with('Z')) {
        (Some(minute), true) if time.len() > 17 => Some(format!("{minute}:00Z")),
        _ => Some(time.to_owned()),
    }
}

pub fn agent(snap: &AgentSnapshot) -> Value {
    let session = snap.persistence.as_ref().and_then(|p| p.get("sessionId"));
    let session = session.map(|id| json!({ "sessionId": id }));
    let background = snap.background_work.map(|work| {
        json!({ "count": work.count, "runningCount": work.running_count.unwrap_or(work.count) })
    });
    json!({
        "id": snap.id,
        "title": snap.title,
        "status": snap.status,
        "provider": snap.provider,
        "model": snap.model,
        "cwd": snap.cwd,
        "workspaceId": snap.workspace_id,
        "metadata": snap.metadata,
        "persistence": session,
        "waitingOn": snap.waiting_on,
        "backgroundWork": background,
        "background": snap.background,
        "requiresAttention": snap.requires_attention,
        "createdAt": snap.created_at,
        "updatedAt": minute(snap.updated_at.as_deref()),
        "lastUserMessageAt": minute(snap.last_user_message_at.as_deref()),
        "archivedAt": snap.archived_at,
    })
}

pub fn workspace(ws: &WorkspaceDescriptor, status: &str) -> Value {
    json!({
        "id": ws.id,
        "name": ws.name,
        "title": ws.title,
        "directory": ws.directory(),
        "workspaceDirectory": ws.directory(),
        "workspaceKind": ws.workspace_kind,
        "status": status,
        "projectId": ws.project_id,
        "projectDisplayName": ws.effective_project_name(),
        "projectRootPath": ws.project_root_path,
        "background": ws.background,
        "pinnedAt": ws.pinned_at,
        "archivingAt": ws.archiving_at,
        "createdAt": ws.created_at,
        "activityAt": minute(ws.activity_at.as_deref()),
        "lastUserMessageAt": minute(ws.last_user_message_at.as_deref()),
        "gitRuntime": ws.git_runtime,
    })
}

pub fn project(project: &ProjectDescriptor) -> Value {
    let name = project.effective_name().trim();
    let folder = || project.project_root_path.rsplit('/').find(|part| !part.is_empty());
    let name = Some(name).filter(|name| !name.is_empty()).or_else(folder);
    let name = name.unwrap_or(&project.project_root_path);
    json!({
        "projectId": project.project_id,
        "projectKey": project.project_id,
        "projectRootPath": project.project_root_path,
        "projectKind": project.project_kind,
        "projectDisplayName": name,
        "displayName": name,
    })
}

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
        assert_eq!(Some("2026-12-28T00:01:00Z"), minute(Some("2026-12-28T00:01:59Z")).as_deref());
        assert_eq!(Some("2026-12-28T00:01:59+08:00"), minute(Some("2026-12-28T00:01:59+08:00")).as_deref());
        assert_eq!(Some("é"), minute(Some("é")).as_deref());
        assert_eq!(None, minute(None));
    }
}
