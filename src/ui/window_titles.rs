use crate::state::{ActiveView, AppState};
use crate::ui::command_center;

/// Default OS window title and brand fallback when no workspace or view is active.
pub const APP_TITLE: &str = "hexu";

/// Maximum character count for the agent prefix in the OS window title.
const MAX_WINDOW_TITLE_AGENT_CHARS: usize = 48;

/// Human-readable label for a non-conversation view.
pub(crate) fn view_label(state: &AppState) -> Option<&str> {
    match state.active_view {
        ActiveView::Conversation => None,
        ActiveView::NewWorkspace => Some(if state.starts_agent_in().is_some() {
            "New agent"
        } else {
            "New workspace"
        }),
        ActiveView::Terminal => Some("Terminal"),
        ActiveView::Browser => Some("Browser"),
        ActiveView::FilePreview => state.file_tabs.entries.iter()
            .find(|tab| Some(tab.id.as_str()) == state.active_file_tab()).map(|tab| tab.title()),
        ActiveView::Cua => Some("Desktop"),
        ActiveView::AotPlugin => state
            .selected_aot_screen
            .as_ref()
            .map(|(plugin, _)| state.plugin_name(plugin)),
        ActiveView::Settings => Some("Settings"),
        view => command_center::Page::ordered()
            .find(|page| page.view() == view)
            .map(|page| page.label()),
    }
}

/// Resolves the active workspace from `selected_workspace_id`, falling back to
/// `selected_agent_id`'s workspace (by `workspace_id` or matching directory).
pub(crate) fn active_workspace(state: &AppState) -> Option<&crate::protocol::WorkspaceDescriptor> {
    if let Some(ws) = state
        .selected_workspace_id
        .as_deref()
        .and_then(|id| state.workspaces.get(id))
    {
        return Some(ws);
    }
    let agent = state
        .selected_agent_id
        .as_deref()
        .and_then(|id| state.agents.get(id))?;
    if let Some(ws) = agent
        .snapshot
        .workspace_id
        .as_deref()
        .and_then(|id| state.workspaces.get(id))
    {
        return Some(ws);
    }
    let cwd = agent.snapshot.cwd.trim_end_matches(['/', '\\']);
    if !cwd.is_empty() {
        return state.workspaces.values().find(|ws| {
            let dir = ws.directory().trim_end_matches(['/', '\\']);
            !dir.is_empty() && dir == cwd
        });
    }
    None
}

/// Canonical project name for `ws`, preferring the `projects` registry when present.
pub(crate) fn workspace_project_name<'a>(
    state: &'a AppState,
    ws: &'a crate::protocol::WorkspaceDescriptor,
) -> &'a str {
    ws.project_id
        .as_deref()
        .and_then(|pid| state.projects.get(pid))
        .map_or_else(|| ws.effective_project_name(), |project| project.effective_name())
}

/// Resolves the cached `(uri, bytes)` project icon for `ws` using the same lookup as sidebar rows.
pub(crate) fn workspace_project_icon<'a>(
    state: &'a AppState,
    ws: &crate::protocol::WorkspaceDescriptor,
) -> Option<&'a (String, std::sync::Arc<[u8]>)> {
    ws.project_id
        .as_deref()
        .and_then(|pid| state.project_icon_for_project_id(pid))
        .or_else(|| state.project_icon_for_cwd(ws.directory()))
        .or_else(|| {
            ws.project_root_path
                .as_deref()
                .and_then(|root| state.project_icon_for_cwd(root))
        })
}

fn push_truncated_chars(out: &mut String, text: &str, max_chars: usize) {
    let mut chars = text.chars();
    for _ in 0..max_chars {
        let Some(ch) = chars.next() else {
            return;
        };
        out.push(ch);
    }
    if chars.next().is_some() {
        if let Some((idx, _)) = out.char_indices().next_back() {
            out.truncate(idx);
        }
        out.push('…');
    }
}

pub(super) fn write_workspace_short_label(
    state: &AppState,
    ws: &crate::protocol::WorkspaceDescriptor,
    out: &mut String,
) {
    let project = workspace_project_name(state, ws).trim();
    let ws_name = ws.sidebar_name(state.config.workspace_names).trim();
    let branch = ws.branch.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let slug = ws.worktree_slug.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if ws.is_worktree() {
        let wt_name = if !ws_name.is_empty() && !ws_name.eq_ignore_ascii_case(project) {
            ws_name
        } else {
            branch.or(slug).unwrap_or(ws_name)
        };
        if !project.is_empty() && !wt_name.is_empty() && !wt_name.eq_ignore_ascii_case(project) {
            out.push_str(project);
            out.push('/');
            out.push_str(wt_name);
        } else if !wt_name.is_empty() {
            out.push_str(wt_name);
        } else {
            out.push_str(project);
        }
    } else if crate::protocol::is_main_name(ws_name) {
        if !project.is_empty() {
            out.push_str(project);
            if let Some(b) = ws.telling_branch() {
                out.push('/');
                out.push_str(b);
            }
        } else {
            out.push_str(ws_name);
        }
    } else if !project.is_empty() && !ws_name.is_empty() && !ws_name.eq_ignore_ascii_case(project) {
        out.push_str(project);
        out.push('/');
        out.push_str(ws_name);
    } else if !ws_name.is_empty() {
        out.push_str(ws_name);
    } else {
        out.push_str(project);
    }
}

/// Formats the current OS window title into `out` without intermediate allocations on hot frames.
pub fn write_window_title(state: &AppState, out: &mut String) {
    if state.vibe.active {
        out.push_str("Vibe Mode - ");
        out.push_str(APP_TITLE);
        return;
    }
    if state.setup.is_some() {
        out.push_str("Setup - ");
        out.push_str(APP_TITLE);
        return;
    }
    let start_len = out.len();
    match state.active_view {
        ActiveView::Conversation => {
            let ws = active_workspace(state);
            let agent = state
                .selected_agent_id
                .as_deref()
                .and_then(|id| state.agents.get(id));
            let agent_title = agent
                .map(|a| a.snapshot.display_title().trim())
                .filter(|s| !s.is_empty());
            let ws_matches_agent = |title: &str| {
                if let Some(ws) = ws {
                    title.eq_ignore_ascii_case(ws.display_name().trim())
                        || title.eq_ignore_ascii_case(ws.sidebar_name(state.config.workspace_names).trim())
                        || title.eq_ignore_ascii_case(workspace_project_name(state, ws).trim())
                } else if let Some(a) = agent {
                    let project = a.project_label.trim();
                    !project.is_empty() && title.eq_ignore_ascii_case(project)
                } else {
                    false
                }
            };
            let fallback_project = if ws.is_none() {
                agent
                    .filter(|a| a.project.is_some() || !a.snapshot.cwd.trim().is_empty())
                    .and_then(|a| {
                        let label = a.project_label.trim();
                        if !label.is_empty() {
                            Some(label)
                        } else {
                            a.snapshot
                                .cwd
                                .trim_end_matches(['/', '\\'])
                                .rsplit(['/', '\\'])
                                .find(|s| !s.is_empty())
                        }
                    })
            } else {
                None
            };
            let has_ws_part = ws.is_some() || fallback_project.is_some();
            if let Some(title) = agent_title
                && (!has_ws_part || !ws_matches_agent(title))
            {
                push_truncated_chars(out, title, MAX_WINDOW_TITLE_AGENT_CHARS);
                if has_ws_part {
                    out.push_str(" · ");
                }
            }
            if let Some(ws) = ws {
                write_workspace_short_label(state, ws, out);
            } else if let Some(project) = fallback_project {
                out.push_str(project);
            }
        }
        ActiveView::Terminal | ActiveView::Browser => {
            if let Some(label) = view_label(state) {
                out.push_str(label);
            }
            if let Some(ws) = active_workspace(state) {
                out.push_str(" · ");
                write_workspace_short_label(state, ws, out);
            }
        }
        ActiveView::Cua => {
            if let Some(label) = view_label(state) {
                out.push_str(label);
            }
            if let Some(host) = state.cua_remote_host_label() {
                out.push_str(" · ");
                out.push_str(&host);
            } else if let Some(ws) = active_workspace(state) {
                out.push_str(" · ");
                write_workspace_short_label(state, ws, out);
            }
        }
        ActiveView::NewWorkspace => {
            if let Some(label) = view_label(state) {
                out.push_str(label);
            }
            if state.starts_agent_in().is_some()
                && let Some(ws) = active_workspace(state)
            {
                out.push_str(" · ");
                write_workspace_short_label(state, ws, out);
            }
        }
        _ => {
            if let Some(label) = view_label(state)
                && !label.is_empty()
            {
                out.push_str(label);
            }
        }
    }
    if out.len() > start_len {
        out.push_str(" - ");
    }
    out.push_str(APP_TITLE);
}

/// Computes the current OS window title.
pub fn window_title(state: &AppState) -> String {
    let mut out = String::with_capacity(64);
    write_window_title(state, &mut out);
    out
}
