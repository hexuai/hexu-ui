use crate::display::{SUMMARY_LENGTH, single_line_summary};
use crate::protocol::{ProviderSubagentDescriptor, ToolCallDetail};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::subagents::state_color;
use crate::ui::widgets::{ButtonKind, CONTROL_HEIGHT, TextButton, paint_status_indicator};
use egui::{Margin, Sense, Ui, Vec2};
use fastframe_fonts::Weight;

/// A provider subagent linked to a tool call, either from the live subagent list or from a child
/// session ID recorded on the call itself.
pub(in crate::ui) enum LinkedSubagent<'a> {
    Descriptor(&'a ProviderSubagentDescriptor),
    SessionId(&'a str),
}

impl<'a> LinkedSubagent<'a> {
    pub(in crate::ui) fn id(&self) -> &'a str {
        match self {
            Self::Descriptor(desc) => &desc.id,
            Self::SessionId(id) => id,
        }
    }
}

/// Provider subagents started by `call_id` or referenced by `detail.child_session_id` or internal
/// subagent tool arguments/outputs (e.g. `send_message`, `SendMessage`, `send_input`, `wait_agent`,
/// `close_agent`, `TaskOutput`, `manage_subagents`).
pub(in crate::ui) fn linked_subagents<'a>(
    provider_subagents: &'a [ProviderSubagentDescriptor],
    call_id: &str,
    name: &str,
    detail: Option<&'a ToolCallDetail>,
) -> Vec<LinkedSubagent<'a>> {
    let child_session_id = detail
        .and_then(|d| d.child_session_id.as_deref())
        .filter(|id| !id.is_empty());
    if provider_subagents.is_empty() {
        return child_session_id.map(LinkedSubagent::SessionId).into_iter().collect();
    }
    let is_sub_agent = detail.is_some_and(|d| d.kind == "sub_agent")
        || crate::subagents::classify_internal_subagent_call(name, detail).is_some();
    let referenced_ids = crate::subagents::referenced_subagent_ids(name, detail);
    let referenced_names = crate::subagents::referenced_swarm_names(name, detail);
    let mut found = Vec::new();
    for desc in provider_subagents {
        let matches_session = child_session_id == Some(desc.id.as_str())
            || referenced_ids.iter().any(|id| *id == desc.id);
        let matches_call = !call_id.is_empty()
            && (desc.tool_call_id.as_deref() == Some(call_id)
                || (is_sub_agent && desc.id == call_id));
        let matches_swarm_name = !referenced_names.is_empty()
            && desc.title.as_deref().map(str::trim).is_some_and(|title| {
                referenced_names.iter().any(|wanted| {
                    title.eq_ignore_ascii_case(wanted)
                        || title
                            .strip_prefix(wanted)
                            .and_then(|rest| rest.strip_prefix('-'))
                            .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
                })
            });
        if (matches_session || matches_call || matches_swarm_name)
            && !found.iter().any(|item: &LinkedSubagent<'_>| item.id() == desc.id)
        {
            found.push(LinkedSubagent::Descriptor(desc));
        }
    }
    if let Some(child_id) = child_session_id
        && !found.iter().any(|item| item.id() == child_id)
    {
        found.push(LinkedSubagent::SessionId(child_id));
    }
    found
}

/// Fallback prompt/subtitle taken from a single linked subagent when the tool call has none.
pub(in crate::ui) fn linked_subagent_description<'a>(
    linked: &[LinkedSubagent<'a>],
    detail: Option<&ToolCallDetail>,
) -> Option<&'a str> {
    if detail
        .and_then(|d| d.description.as_deref())
        .is_some_and(|s| !s.trim().is_empty())
    {
        return None;
    }
    match linked {
        [LinkedSubagent::Descriptor(desc)] => desc
            .description
            .as_deref()
            .or(desc.subtitle.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// Shows buttons to open the provider subagents linked to a tool call. Returns the clicked ID.
pub(in crate::ui) fn show_linked_subagents(
    ui: &mut Ui,
    p: &Palette,
    anim_time: f64,
    linked: &[LinkedSubagent<'_>],
    row_label: &str,
) -> Option<String> {
    let mut open_id = None;
    egui::Frame::new()
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for item in linked {
                ui.horizontal(|ui| {
                    ui.set_min_height(ui_row(CONTROL_HEIGHT));
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let mut button_label = "Open subagent";
                    if let LinkedSubagent::Descriptor(desc) = item {
                        let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                        paint_status_indicator(
                            ui.painter(),
                            dot_rect.center(),
                            desc.agent_status(),
                            p,
                            anim_time,
                        );
                        let title = desc.display_title();
                        let explicit_title = desc
                            .title
                            .as_deref()
                            .map(str::trim)
                            .is_some_and(|t| !t.is_empty());
                        let show_title = linked.len() > 1
                            || desc.is_swarm()
                            || (explicit_title && title != row_label && title != desc.id);
                        if show_title {
                            let label = single_line_summary(title, SUMMARY_LENGTH);
                            ui.label(
                                egui::RichText::new(label)
                                    .font(ui_font(Weight::Medium, 13.0))
                                    .color(p.foreground),
                            );
                        }
                        if desc.is_swarm() {
                            button_label = "Open worker";
                            let meta = match desc.swarm_model() {
                                Some(model) => format!("{} · {}", desc.state_label(), model),
                                None => desc.state_label().to_owned(),
                            };
                            let meta_color = state_color(p, desc.agent_status(), p.surface1);
                            ui.label(
                                egui::RichText::new(meta)
                                    .font(ui_font(Weight::Regular, 12.0))
                                    .color(meta_color),
                            );
                        }
                    }
                    if TextButton::new(ButtonKind::Secondary, button_label)
                        .show(ui, p)
                        .clicked()
                    {
                        open_id = Some(item.id().to_owned());
                    }
                });
            }
        });
    open_id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_subagents_match_by_tool_call_id_and_child_session_id() {
        let codex = ProviderSubagentDescriptor {
            id: "thread-1".into(),
            tool_call_id: Some("call-1".into()),
            title: Some("Sub-agent".into()),
            ..Default::default()
        };
        let second = ProviderSubagentDescriptor {
            id: "thread-2".into(),
            tool_call_id: Some("call-1".into()),
            title: Some("Explorer".into()),
            ..Default::default()
        };
        let opencode = ProviderSubagentDescriptor {
            id: "ses-child".into(),
            tool_call_id: Some("call-oc".into()),
            ..Default::default()
        };
        let list = [codex, second, opencode];

        let detail = ToolCallDetail { kind: "sub_agent".into(), ..Default::default() };
        let ids: Vec<_> = linked_subagents(&list, "call-1", "Sub-agent", Some(&detail))
            .into_iter()
            .map(|item| item.id())
            .collect();
        assert_eq!(ids, ["thread-1", "thread-2"]);

        let oc_detail = ToolCallDetail {
            kind: "sub_agent".into(),
            child_session_id: Some("ses-child".into()),
            ..Default::default()
        };
        let ids: Vec<_> = linked_subagents(&list, "call-oc", "Task", Some(&oc_detail))
            .into_iter()
            .map(|item| item.id())
            .collect();
        assert_eq!(ids, ["ses-child"]);

        let fallback_detail = ToolCallDetail {
            kind: "sub_agent".into(),
            child_session_id: Some("ses-unlisted".into()),
            ..Default::default()
        };
        let ids: Vec<_> = linked_subagents(&list, "call-other", "Task", Some(&fallback_detail))
            .into_iter()
            .map(|item| item.id())
            .collect();
        assert_eq!(ids, ["ses-unlisted"]);
        let links = linked_subagents(&[], "call-other", "Task", Some(&fallback_detail));
        assert!(matches!(links.as_slice(), [LinkedSubagent::SessionId("ses-unlisted")]));

        // Follow-up message and control calls link to active descriptors by referenced ID.
        let agy_send = ToolCallDetail {
            kind: "plain_text".into(),
            label: Some("To thread-2".into()),
            ..Default::default()
        };
        let ids: Vec<_> = linked_subagents(&list, "call-msg", "send_message", Some(&agy_send))
            .into_iter()
            .map(|item| item.id())
            .collect();
        assert_eq!(ids, ["thread-2"]);

        let codex_send = ToolCallDetail {
            kind: "unknown".into(),
            input: Some(serde_json::json!({ "thread_id": "thread-1", "message": "Status?" }).into()),
            ..Default::default()
        };
        let ids: Vec<_> = linked_subagents(&list, "call-inp", "send_input", Some(&codex_send))
            .into_iter()
            .map(|item| item.id())
            .collect();
        assert_eq!(ids, ["thread-1"]);
    }
}
