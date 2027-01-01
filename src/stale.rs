//! Agents, workspaces and projects without activity for a week, by the rules of `paseo-cleanup`.

use crate::display::parse_iso_secs;
use crate::protocol::{AgentSnapshot, ProjectDescriptor, WorkspaceDescriptor};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const DAY: i64 = 86_400;
const STALE_AFTER: i64 = 7 * DAY;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaleItem {
    pub id: String,
    pub name: String,
    pub reason: String,
    pub folder: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stale {
    pub agents: Vec<StaleItem>,
    pub workspaces: Vec<StaleItem>,
    /// Quiet workspaces whose archive would delete work, with the reason why they are not offered.
    pub kept: Vec<StaleItem>,
    pub projects: Vec<StaleItem>,
}

impl Stale {
    pub fn is_empty(&self) -> bool {
        self.agents.is_empty() && self.workspaces.is_empty() && self.kept.is_empty() && self.projects.is_empty()
    }
}

fn secs(at: Option<&str>) -> Option<i64> {
    at.and_then(parse_iso_secs)
}

fn quiet(secs: i64) -> String {
    match secs / DAY {
        1 => "Quiet for 1 day".to_owned(),
        days => format!("Quiet for {days} days"),
    }
}

/// Why archiving a workspace would delete work. What git does not say counts as a risk.
fn risk(workspace: &WorkspaceDescriptor, is_missing: bool) -> Option<String> {
    let git = workspace.git_runtime.as_ref();
    let field = |path: &str| git.and_then(|git| git.pointer(path));
    let is_owned = field("/isPaseoOwnedWorktree").and_then(Value::as_bool);
    let is_worktree = is_owned.unwrap_or(workspace.workspace_kind == "worktree");
    if is_missing || !is_worktree {
        return None;
    }
    match field("/isDirty").and_then(Value::as_bool) {
        Some(true) => return Some("it has uncommitted changes".to_owned()),
        None => return Some("its uncommitted changes are unknown".to_owned()),
        Some(false) => {}
    }
    match field("/aheadBehind/ahead").and_then(Value::as_u64) {
        Some(0) => None,
        Some(1) => Some("1 commit is not on its base branch".to_owned()),
        Some(ahead) => Some(format!("{ahead} commits are not on its base branch")),
        None => Some("its commits ahead of the base branch are unknown".to_owned()),
    }
}

pub struct Facts<'a> {
    pub agents: Vec<&'a AgentSnapshot>,
    pub workspaces: Vec<&'a WorkspaceDescriptor>,
    pub empty_projects: Vec<&'a ProjectDescriptor>,
    /// Pinned agents and workspaces, and the open ones.
    pub in_use: HashSet<&'a str>,
    /// When a workspace was last opened here.
    pub opened: HashMap<&'a str, i64>,
    /// Folders that no longer exist on the daemon's computer.
    pub missing: &'a HashSet<String>,
    pub now: i64,
}

pub fn find(facts: &Facts<'_>) -> Stale {
    let now = facts.now;
    let mut stale = Stale::default();
    let mut busy: HashSet<&str> = HashSet::new();
    let mut latest: HashMap<&str, i64> = HashMap::new();
    let mut aged: Vec<(i64, StaleItem)> = Vec::new();
    for agent in facts.agents.iter().filter(|agent| agent.archived_at.is_none()) {
        let places = [agent.workspace_id.as_deref(), Some(agent.cwd.as_str()).filter(|cwd| !cwd.is_empty())];
        if !agent.is_finished() {
            busy.extend(places.into_iter().flatten());
            continue;
        }
        let last = secs(agent.updated_at.as_deref()).max(secs(agent.last_user_message_at.as_deref()));
        let Some(last) = last else { continue };
        for place in places.into_iter().flatten() {
            let at = latest.entry(place).or_insert(last);
            *at = last.max(*at);
        }
        if now - last >= STALE_AFTER && !facts.in_use.contains(agent.id.as_str()) {
            let name = agent.display_title().to_owned();
            aged.push((last, StaleItem { id: agent.id.clone(), name, reason: quiet(now - last), folder: agent.cwd.clone() }));
        }
    }
    stale.agents = oldest_first(aged);

    let mut offered = Vec::new();
    let mut kept = Vec::new();
    for workspace in &facts.workspaces {
        let folder = workspace.workspace_directory.as_deref().or(workspace.project_root_path.as_deref()).unwrap_or_default();
        let id = workspace.id.as_str();
        if workspace.archiving_at.is_some()
            || workspace.pinned_at.is_some()
            || facts.in_use.contains(id)
            || busy.contains(id)
            || busy.contains(folder)
        {
            continue;
        }
        let known = [
            secs(workspace.activity_at.as_deref()),
            secs(workspace.last_user_message_at.as_deref()),
            facts.opened.get(id).copied(),
            latest.get(id).copied(),
            latest.get(folder).copied(),
        ];
        let last = known.into_iter().flatten().max().or_else(|| secs(workspace.created_at.as_deref()));
        let Some(last) = last.filter(|last| now - last >= STALE_AFTER) else { continue };
        let is_missing = facts.missing.contains(folder);
        let mut reason = quiet(now - last);
        if is_missing {
            reason.push_str(", folder missing");
        }
        let risk = risk(workspace, is_missing);
        if let Some(risk) = &risk {
            reason = format!("{reason}, kept because {risk}");
        }
        let project = workspace.effective_project_name();
        let title = workspace.title_across_projects();
        let name = if title == project { title.to_owned() } else { format!("{project} / {title}") };
        let item = StaleItem { id: workspace.id.clone(), name, reason, folder: folder.to_owned() };
        if risk.is_some() { &mut kept } else { &mut offered }.push((last, item));
    }
    stale.workspaces = oldest_first(offered);
    stale.kept = oldest_first(kept);

    let used: HashSet<&str> = facts.workspaces.iter().filter_map(|workspace| workspace.project_id.as_deref()).collect();
    let unused = facts.empty_projects.iter().filter(|project| !used.contains(project.project_id.as_str()));
    stale.projects = unused
        .map(|project| StaleItem {
            id: project.project_id.clone(),
            name: project.effective_name().to_owned(),
            reason: if facts.missing.contains(&project.project_root_path) {
                "No workspaces, folder missing".to_owned()
            } else {
                "No workspaces".to_owned()
            },
            folder: project.project_root_path.clone(),
        })
        .collect();
    stale.projects.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    stale
}

fn oldest_first(mut items: Vec<(i64, StaleItem)>) -> Vec<StaleItem> {
    items.sort_by(|(a, one), (b, other)| a.cmp(b).then_with(|| one.id.cmp(&other.id)));
    items.into_iter().map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: i64 = 1_798_545_600; // 2026-12-29T12:00:00Z
    const OLD: &str = "2026-12-01T12:00:00Z";
    const NEW: &str = "2026-12-28T12:00:00Z";

    fn agent(id: &str, fields: Value) -> AgentSnapshot {
        let mut value = json!({ "id": id, "provider": "claude", "cwd": format!("/w/{id}"), "status": "idle",
            "title": id, "updatedAt": OLD });
        value.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }

    fn workspace(id: &str, fields: Value) -> WorkspaceDescriptor {
        let mut value = json!({ "id": id, "name": id, "projectId": "p", "projectDisplayName": "atlas",
            "workspaceDirectory": format!("/w/{id}"), "createdAt": OLD });
        value.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }

    fn found(agents: &[AgentSnapshot], workspaces: &[WorkspaceDescriptor], in_use: &[&str], missing: &[&str]) -> Stale {
        let missing = missing.iter().map(|path| (*path).to_owned()).collect();
        find(&Facts {
            agents: agents.iter().collect(),
            workspaces: workspaces.iter().collect(),
            empty_projects: Vec::new(),
            in_use: in_use.iter().copied().collect(),
            opened: HashMap::from([("opened", NOW - DAY)]),
            missing: &missing,
            now: NOW,
        })
    }

    fn ids(items: &[StaleItem]) -> Vec<&str> {
        items.iter().map(|item| item.id.as_str()).collect()
    }

    #[test]
    fn an_agent_is_stale_after_a_quiet_week_unless_something_still_goes_on() {
        let agents = [
            agent("quiet", json!({})),
            agent("older", json!({ "updatedAt": "2026-11-01T12:00:00Z" })),
            agent("asked", json!({ "lastUserMessageAt": NEW })),
            agent("running", json!({ "status": "running" })),
            agent("waits", json!({ "waitingOn": 1 })),
            agent("background", json!({ "backgroundWork": { "count": 1 } })),
            agent("undated", json!({ "updatedAt": null })),
            agent("pinned", json!({})),
        ];
        let stale = found(&agents, &[], &["pinned"], &[]);
        assert_eq!(ids(&stale.agents), ["older", "quiet"]);
        assert_eq!(stale.agents[1].reason, "Quiet for 28 days");
        // A second short of a week.
        let edge = |at: &str| found(&[agent("a", json!({ "updatedAt": at }))], &[], &[], &[]).agents.len();
        assert_eq!((edge("2026-12-22T12:00:00Z"), edge("2026-12-22T12:00:01Z")), (1, 0));
    }

    #[test]
    fn a_workspace_with_any_recent_or_running_work_is_left_out() {
        let agents = [
            agent("a", json!({ "workspaceId": "recent", "updatedAt": NEW })),
            agent("b", json!({ "workspaceId": "busy", "status": "running" })),
            agent("c", json!({ "cwd": "/w/by-folder", "status": "running" })),
        ];
        let workspaces = [
            workspace("quiet", json!({})),
            workspace("recent", json!({})),
            workspace("busy", json!({})),
            workspace("by-folder", json!({})),
            workspace("pinned", json!({ "pinnedAt": OLD })),
            workspace("open", json!({})),
            workspace("opened", json!({})),
            workspace("undated", json!({ "createdAt": null })),
        ];
        assert_eq!(ids(&found(&agents, &workspaces, &["open"], &[]).workspaces), ["quiet"]);
    }

    #[test]
    fn a_worktree_with_work_that_exists_nowhere_else_is_kept_with_the_reason() {
        let git = |dirty: Value, ahead: Value| {
            json!({ "gitRuntime": { "isPaseoOwnedWorktree": true, "isDirty": dirty, "aheadBehind": ahead } })
        };
        let workspaces = [
            workspace("clean", git(json!(false), json!({ "ahead": 0, "behind": 2 }))),
            workspace("dirty", git(json!(true), json!({ "ahead": 0, "behind": 0 }))),
            workspace("ahead", git(json!(false), json!({ "ahead": 3, "behind": 0 }))),
            workspace("unknown", git(json!(null), json!(null))),
            workspace("silent", json!({ "workspaceKind": "worktree" })),
        ];
        let stale = found(&[], &workspaces, &[], &[]);
        assert_eq!(ids(&stale.workspaces), ["clean"]);
        assert_eq!(ids(&stale.kept), ["ahead", "dirty", "silent", "unknown"]);
        assert_eq!(stale.kept[0].reason, "Quiet for 28 days, kept because 3 commits are not on its base branch");
        // Nothing is left to delete in a folder that is gone.
        let stale = found(&[], &workspaces[1..2], &[], &["/w/dirty"]);
        assert_eq!(stale.workspaces[0].reason, "Quiet for 28 days, folder missing");
    }

    #[test]
    fn a_project_is_offered_only_without_workspaces() {
        let project = |id: &str| ProjectDescriptor {
            project_id: id.into(),
            project_display_name: id.into(),
            project_root_path: format!("/p/{id}"),
            ..Default::default()
        };
        let (p, empty) = (project("p"), project("empty"));
        let workspaces = [workspace("w", json!({}))];
        let missing = HashSet::from(["/p/empty".to_owned()]);
        let stale = find(&Facts {
            agents: Vec::new(),
            workspaces: workspaces.iter().collect(),
            empty_projects: vec![&p, &empty],
            in_use: HashSet::new(),
            opened: HashMap::new(),
            missing: &missing,
            now: NOW,
        });
        assert_eq!(ids(&stale.projects), ["empty"]);
        assert_eq!(stale.projects[0].reason, "No workspaces, folder missing");
    }
}
