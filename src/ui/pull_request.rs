//! The pull request of a workspace: the pill above the composer with its checks, and the mark in
//! the sidebar.

use crate::icons::Icon;
use crate::protocol::{PullRequest, PullRequestCheck, PullRequestState};
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::subagents::{Mark, pill};
use crate::ui::widgets::{
    menu_row_height, MenuRow, cached_no_wrap_galley, hover_fill, menu_row, menu_separator, paint_icon,
    paint_truncated_text, row_galley_top, segmented_control, text_tooltip, tooltip, truncated_galley,
    wrapped_galley,
};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Ui, Vec2};
use fastframe_fonts::Weight;

const MENU_WIDTH: f32 = 360.0;
/// Height of the checks before they scroll.
const CHECKS_HEIGHT: f32 = 240.0;

pub fn state_icon(state: PullRequestState, p: &Palette) -> (Icon, Color32) {
    match state {
        PullRequestState::Draft => (Icon::GitPullRequestDraft, p.foreground_muted),
        PullRequestState::Open => (Icon::GitPullRequest, p.status_success),
        PullRequestState::Merged => (Icon::GitMerge, p.status_merged),
        PullRequestState::Closed => (Icon::GitPullRequestClosed, p.status_danger),
    }
}

/// The checks in a few words: what failed, else what still runs, else that all is well. Without a
/// list there is nothing to count.
fn tally_mark(pull: &PullRequest, p: &Palette) -> Option<(Icon, Color32, String)> {
    let tally = pull.tally();
    let counted = |count: usize, word: &str| match pull.checks.as_deref() {
        Some([_, ..]) => format!("{count} {word}"),
        _ => format!("Checks {word}"),
    };
    if tally.failed > 0 {
        Some((Icon::CircleX, p.status_danger, counted(tally.failed, "failed")))
    } else if tally.running > 0 {
        Some((Icon::Clock, p.status_warning, counted(tally.running, "running")))
    } else if tally.passed > 0 {
        Some((Icon::CircleCheck, p.status_success, "Passed".to_owned()))
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckGroup {
    Failed,
    Running,
    Passed,
    Skipped,
}

impl CheckGroup {
    const ALL: [Self; 4] = [Self::Failed, Self::Running, Self::Passed, Self::Skipped];

    fn of(check: &PullRequestCheck) -> Self {
        match check.status.as_str() {
            "failure" => Self::Failed,
            "success" => Self::Passed,
            "skipped" | "cancelled" => Self::Skipped,
            _ => Self::Running,
        }
    }

    fn appearance(self, p: &Palette) -> (&'static str, Icon, Color32) {
        match self {
            Self::Failed => ("failed", Icon::CircleX, p.status_danger),
            Self::Running => ("running", Icon::Clock, p.status_warning),
            Self::Passed => ("passed", Icon::CircleCheck, p.status_success),
            Self::Skipped => ("skipped", Icon::SquareSlash, p.foreground_muted),
        }
    }
}

/// Shows how many checks are in each state, and lets the user pick one state. Checks that all have
/// the same state need neither.
fn show_check_summary(
    ui: &mut Ui,
    p: &Palette,
    checks: &[&PullRequestCheck],
    id: egui::Id,
) -> Option<CheckGroup> {
    let groups = CheckGroup::ALL.map(|group| {
        let count = checks
            .iter()
            .filter(|check| CheckGroup::of(check) == group)
            .count();
        (group, count)
    });
    if groups.iter().filter(|(_, count)| *count > 0).count() < 2 {
        return None;
    }
    ui.add_space(6.0);
    let mut selected = ui.ctx().data(|data| data.get_temp::<CheckGroup>(id));
    selected = selected.filter(|selected| {
        groups
            .iter()
            .any(|&(group, count)| group == *selected && count > 0)
    });

    let (track, _) =
        ui.allocate_exact_size(Vec2::new((ui.available_width() - 16.0).max(0.0), 5.0), Sense::hover());
    let track = track.translate(Vec2::new(8.0, 0.0));
    ui.painter()
        .rect_filled(track, CornerRadius::same(3), p.surface1);
    let mut seen = 0;
    for (group, count) in groups {
        if count > 0 {
            let left = track.left() + track.width() * seen as f32 / checks.len() as f32;
            seen += count;
            let right = track.left() + track.width() * seen as f32 / checks.len() as f32;
            let segment = Rect::from_min_max(
                Pos2::new(left, track.top()),
                Pos2::new(right, track.bottom()),
            );
            let radius = CornerRadius {
                nw: if left == track.left() { 3 } else { 0 },
                sw: if left == track.left() { 3 } else { 0 },
                ne: if seen == checks.len() { 3 } else { 0 },
                se: if seen == checks.len() { 3 } else { 0 },
            };
            let (_, _, tint) = group.appearance(p);
            ui.painter().rect_filled(segment, radius, tint);
        }
    }

    ui.add_space(8.0);
    let mut choices = vec![(None, format!("All {}", checks.len()))];
    choices.extend(groups.into_iter().filter(|&(_, count)| count > 0).map(|(group, count)| {
        let (label, _, _) = group.appearance(p);
        (Some(group), format!("{count} {label}"))
    }));
    let choices: Vec<_> = choices.iter().map(|(group, label)| (*group, label.as_str())).collect();
    egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 0)).show(ui, |ui| {
        if let Some(picked) = segmented_control(ui, p, &choices, selected) {
            selected = picked;
        }
    });
    if let Some(group) = selected {
        ui.ctx().data_mut(|data| data.insert_temp(id, group));
    } else {
        ui.ctx().data_mut(|data| data.remove::<CheckGroup>(id));
    }
    ui.add_space(4.0);
    selected
}

/// Shows the pull request of the selected workspace, with its checks in a menu.
pub fn show_pill(ui: &mut Ui, state: &AppState, p: &Palette) {
    let workspace = state.selected_workspace_id.as_ref().and_then(|id| state.workspaces.get(id));
    let Some((workspace, pull)) = workspace.and_then(|w| Some((w, w.pull_request()?))) else {
        return;
    };
    let pull_state = pull.state();
    let name = pull.name();
    let (icon, tint) = state_icon(pull_state, p);
    let label = match pull_state {
        PullRequestState::Merged | PullRequestState::Closed => format!("{name} {}", pull_state.label().to_lowercase()),
        _ => name.clone(),
    };
    let mut parts = vec![(Mark::Tinted(icon, tint), label)];
    // The checks of a finished pull request no longer matter.
    let checks = tally_mark(pull, p).filter(|_| pull_state.is_unfinished());
    if let Some((icon, tint, text)) = checks {
        parts.push((Mark::Tinted(icon, tint), text));
    }
    let popup_id = ui.make_persistent_id("composer_pull_request");
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let resp = pill(ui, state, p, &parts, open);
    let spoken = format!("{} {name}, {}", pull.noun(), pull_state.label().to_lowercase());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, &spoken));
    egui::Popup::menu(&resp)
        .id(popup_id)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(4.0)
        .align(egui::RectAlign::TOP_START)
        .show(|ui| {
            let available = (ui.ctx().content_rect().width() - 24.0).max(1.0);
            ui.set_width(MENU_WIDTH.min(available));
            ui.spacing_mut().item_spacing.y = 0.0;
            show_menu(ui, p, pull, workspace.forge_name());
        });
    if !open {
        tooltip(resp, p, &pull.title, None);
    }
}

fn show_menu(ui: &mut Ui, p: &Palette, pull: &PullRequest, forge: &str) {
    show_heading(ui, p, pull);
    let pull_state = pull.state();
    if pull_state.is_unfinished() {
        let review = match pull.review_decision.as_deref() {
            Some("approved") => Some((Icon::CircleCheck, p.status_success, "Approved")),
            Some("changes_requested") => Some((Icon::CircleAlert, p.status_danger, "Changes requested")),
            Some("pending") => Some((Icon::Clock, p.foreground_muted, "Waiting for a review")),
            _ => None,
        };
        let conflict = pull.mergeable.as_deref() == Some("CONFLICTING");
        let conflict_text = format!("Conflicts with {}", pull.base_ref_name);
        let conflict = conflict.then_some((Icon::TriangleAlert, p.status_warning, conflict_text.as_str()));
        for (icon, tint, text) in review.into_iter().chain(conflict) {
            show_line(ui, p, icon, tint, text, "", false);
        }
    }
    let checks = pull.sorted_checks();
    if !checks.is_empty() {
        menu_separator(ui, p);
        let filter_id = ui.make_persistent_id((&pull.url, "check_filter"));
        let selected = show_check_summary(ui, p, &checks, filter_id);
        let height = (checks.len() as f32 * menu_row_height()).min(ui_row(CHECKS_HEIGHT));
        egui::ScrollArea::vertical()
            .id_salt((filter_id, selected.map(|group| group as u8)))
            .max_height(height)
            // One or two checks are lower than the least height that egui gives a list.
            .min_scrolled_height(height)
            // The menu grows upwards: fewer rows would move the choice away from the pointer.
            .auto_shrink(false)
            .show(ui, |ui| {
                for check in checks
                    .into_iter()
                    .filter(|check| selected.is_none_or(|group| group == CheckGroup::of(check)))
                {
                    let (_, icon, tint) = CheckGroup::of(check).appearance(p);
                    let url = check.url.as_deref().filter(|url| is_web_link(url));
                    let note = match check.status.as_str() {
                        "skipped" => "Skipped",
                        "cancelled" => "Cancelled",
                        _ => check.duration.as_deref().unwrap_or_default(),
                    };
                    if show_line(ui, p, icon, tint, &check.name, note, url.is_some())
                        && let Some(url) = url
                    {
                        ui.close();
                        if let Err(err) = crate::browser::open_external_url(url) {
                            log::warn!("failed to open check link: {err}");
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        }
                    }
                }
            });
    } else if pull_state.is_unfinished()
        && let Some((icon, tint, label)) = tally_mark(pull, p)
    {
        menu_separator(ui, p);
        show_line(ui, p, icon, tint, &label, "", false);
    }
    if !is_web_link(&pull.url) {
        return;
    }
    menu_separator(ui, p);
    let label = format!("Open on {forge}");
    let open_row = MenuRow { icon: Some(Icon::ExternalLink), label: &label, ..Default::default() };
    if menu_row(ui, p, open_row).clicked() {
        ui.close();
        if let Err(err) = crate::browser::open_external_url(&pull.url) {
            log::warn!("failed to open pull request link: {err}");
            ui.ctx().open_url(egui::OpenUrl::new_tab(&pull.url));
        }
    }
    let copy_row = MenuRow { icon: Some(Icon::Link), label: "Copy link", ..Default::default() };
    if menu_row(ui, p, copy_row).clicked() {
        ui.ctx().copy_text(pull.url.clone());
        ui.close();
    }
}

/// The title with the number, the state and the branches below it.
fn show_heading(ui: &mut Ui, p: &Palette, pull: &PullRequest) {
    let pad = Vec2::new(8.0, 6.0);
    let width = ui.available_width() - 2.0 * pad.x;
    let title = wrapped_galley(ui, pull.title.trim(), ui_font(Weight::Medium, 13.0), p.foreground, width);
    let gap = 2.0;
    let line = ui_row(18.0);
    let size = Vec2::new(ui.available_width(), (2.0 * pad.y + title.size().y + gap + line).ceil());
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let at = rect.min + pad;
    let cy = at.y + title.size().y + gap + line * 0.5;
    ui.painter().galley(at, title, p.foreground);

    let pull_state = pull.state();
    let (icon, tint) = state_icon(pull_state, p);
    paint_icon(ui, icon, Pos2::new(at.x + 7.0, cy), 14.0, tint);
    let font = ui_font(Weight::Regular, 12.0);
    let text = format!("{} {}", pull.name(), pull_state.label().to_lowercase());
    let galley = cached_no_wrap_galley(ui.painter(), &text, font.clone(), p.foreground_muted);
    let mut left = at.x + 20.0;
    let top = row_galley_top(ui.painter(), cy, &galley);
    let taken = galley.size().x;
    ui.painter().galley(Pos2::new(left, top), galley, p.foreground_muted);
    left += taken + 12.0;
    if !pull.head_ref_name.is_empty() && !pull.base_ref_name.is_empty() {
        // A long branch is cut before the one it goes into.
        let color = p.foreground_extra_muted;
        let base = format!(" into {}", pull.base_ref_name);
        let base = truncated_galley(ui.painter(), &base, font.clone(), color, width * 0.4);
        let room = rect.right() - pad.x - left - base.size().x;
        let shown = paint_truncated_text(ui.painter(), left, cy, room, &pull.head_ref_name, font.clone(), color);
        let at = Pos2::new(left + shown, row_galley_top(ui.painter(), cy, &base));
        ui.painter().galley(at, base, color);
        if shown > room - 12.0 {
            text_tooltip(resp, p, &format!("{} into {}", pull.head_ref_name, pull.base_ref_name), font);
        }
    }
}

/// A line of the menu with a coloured icon and a short note at its end. Returns whether it was
/// clicked, which only a line with a link can be.
fn show_line(ui: &mut Ui, p: &Palette, icon: Icon, tint: Color32, text: &str, note: &str, link: bool) -> bool {
    let size = Vec2::new(ui.available_width(), menu_row_height());
    let sense = if link { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hot = link && (resp.hovered() || resp.has_focus());
    if hot {
        ui.painter().rect_filled(rect, CornerRadius::same(5), hover_fill(p));
    }
    if link && resp.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            5,
            egui::Stroke::new(1.0, p.border_focus),
            egui::StrokeKind::Inside,
        );
    }
    let cy = rect.center().y;
    paint_icon(ui, icon, Pos2::new(rect.left() + 15.0, cy), 14.0, tint);
    let mut right = rect.right() - 8.0;
    if link {
        let color = if hot { p.foreground } else { p.foreground_muted };
        paint_icon(ui, Icon::ExternalLink, Pos2::new(right - 7.0, cy), 14.0, color);
        right -= 23.0;
    }
    if !note.is_empty() {
        let galley = cached_no_wrap_galley(ui.painter(), note, ui_font(Weight::Regular, 12.0), p.foreground_extra_muted);
        right -= galley.size().x;
        let at = Pos2::new(right, row_galley_top(ui.painter(), cy, &galley));
        ui.painter().galley(at, galley, p.foreground_extra_muted);
        right -= 10.0;
    }
    let left = rect.left() + 30.0;
    let font = ui_font(Weight::Regular, 13.0);
    let room = right - left;
    let shown = paint_truncated_text(ui.painter(), left, cy, room, text, font.clone(), p.foreground);
    resp.widget_info(|| {
        let role = if link { egui::Role::Link } else { egui::Role::Label };
        let label = if note.is_empty() { text.to_owned() } else { format!("{text}, {note}") };
        egui::WidgetInfo::labeled(role, true, label)
    });
    let clicked = resp.clicked();
    if shown > room - 12.0 {
        text_tooltip(resp, p, text, font);
    }
    clicked
}

/// Links come from the forge, so only those a browser opens are followed.
pub fn is_web_link(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// The pull request in a sidebar row, `size` wide around `center`, with a dot while a check fails.
pub fn paint_sidebar_mark(ui: &Ui, p: &Palette, pull: &PullRequest, center: Pos2, size: f32, behind: Color32) {
    let (icon, tint) = state_icon(pull.state(), p);
    paint_icon(ui, icon, center, size, tint);
    if pull.state().is_unfinished() && pull.tally().failed > 0 {
        let at = center + Vec2::new(size * 0.5 - 1.0, -size * 0.5 + 1.0);
        ui.painter().circle_filled(at, 4.0, behind);
        ui.painter().circle_filled(at, 2.5, p.dot_danger);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CheckTally, WorkspaceDescriptor};
    use serde_json::{Value, json};

    fn pull(value: Value) -> PullRequest {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_workspace_carries_the_pull_request_of_its_branch() {
        let workspace: WorkspaceDescriptor = serde_json::from_value(json!({
            "id": "w",
            "forge": "gitlab",
            "githubRuntime": { "pullRequest": {
                "url": "https://gitlab.com/a/b/-/merge_requests/7", "title": "T", "state": "open", "isMerged": false
            } }
        }))
        .unwrap();
        let pull = workspace.pull_request().unwrap();
        assert_eq!(("!7", "Merge request"), (pull.name().as_str(), pull.noun()));
        assert_eq!("GitLab", workspace.forge_name());
        let none: WorkspaceDescriptor =
            serde_json::from_value(json!({ "id": "w", "githubRuntime": { "pullRequest": null } })).unwrap();
        assert!(none.pull_request().is_none());
    }

    #[test]
    fn the_state_tells_drafts_and_merges_apart() {
        let state = |state: &str, merged: bool, draft: bool| {
            pull(json!({ "url": "u", "state": state, "isMerged": merged, "isDraft": draft })).state()
        };
        assert_eq!(PullRequestState::Open, state("OPEN", false, false));
        assert_eq!(PullRequestState::Draft, state("open", false, true));
        assert_eq!(PullRequestState::Merged, state("closed", true, true));
        assert_eq!(PullRequestState::Closed, state("closed", false, true));
    }

    #[test]
    fn the_menu_is_as_high_as_its_checks() {
        let ctx = egui::Context::default();
        let fonts = fastframe_fonts::FontSetup::default().primary(fastframe_fonts::Primary::Inter);
        ctx.set_fonts(fonts.definitions());
        let height = |checks: usize| {
            let checks: Vec<_> = (0..checks).map(|i| json!({ "name": format!("c{i}"), "status": "success" })).collect();
            let pull = pull(json!({ "url": "https://github.com/a/b/pull/1", "title": "T", "state": "open", "checks": checks }));
            let mut height = 0.0;
            for _ in 0..2 {
                ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let p = Palette::for_theme(crate::theme::ThemeKind::Light);
                    height = ui.scope(|ui| show_menu(ui, &p, &pull, "GitHub")).response.rect.height();
                })
                .drop_without_applying_deltas();
            }
            height
        };
        let row = menu_row_height();
        assert_eq!((row, row), (height(2) - height(1), height(3) - height(2)));
    }

    #[test]
    fn failed_checks_come_first_and_skipped_ones_do_not_count() {
        let pull = pull(json!({ "url": "https://github.com/a/b/pull/12", "checksStatus": "success", "checks": [
            { "name": "a", "status": "success" }, { "name": "b", "status": "skipped" },
            { "name": "c", "status": "pending" }, { "name": "d", "status": "failure" }
        ] }));
        assert_eq!(CheckTally { passed: 1, failed: 1, running: 1 }, pull.tally());
        let order: Vec<_> = pull.sorted_checks().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(["d", "c", "a", "b"], order.as_slice());
        assert_eq!("#12", pull.name());
    }

    #[test]
    fn a_forge_without_a_list_reports_one_status() {
        let tally = |status: &str| pull(json!({ "url": "u", "checksStatus": status })).tally();
        assert_eq!(1, tally("failure").failed);
        assert_eq!(1, tally("pending").running);
        assert_eq!(CheckTally::default(), tally("none"));
    }

    #[test]
    fn only_web_links_open() {
        assert!(is_web_link("https://github.com/a/b/pull/1"));
        assert!(!is_web_link("file:///etc/passwd"));
        assert!(!is_web_link("javascript:alert(1)"));
    }
}
