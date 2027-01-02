//! Decoders for typed fields shared by server messages.

use super::bytes::ByteReader;
use super::intern::{InternDecoder, InternSlotRef};
use super::tpv::read_tpv;
use crate::protocol::{
    AgentMetric, AgentUsage, Checkout, ForgeRuntime, McpTool, ProjectDescriptor, ProjectPlacement,
    PullRequest, PullRequestCheck, TimelineItem, TodoItem, ToolCallDetail, ToolInput,
    format_readable_value,
};
use std::sync::{Arc, OnceLock};

const COMPACT_STATUS: [&str; 14] = [
    "idle",
    "running",
    "waiting",
    "done",
    "error",
    "completed",
    "pending",
    "failed",
    "in_progress",
    "active",
    "initializing",
    "closed",
    "needs_input",
    "attention",
];

pub(super) fn read_project_descriptor(
    r: &mut ByteReader<'_>,
    intern: &mut InternDecoder,
) -> Result<ProjectDescriptor, &'static str> {
    let mask = r.u8()?;
    let project_id = intern.read_str(r)?;
    let project_display_name = intern.read_str(r)?;
    let project_root_path = intern.read_str(r)?;
    let project_custom_name = if mask & (1 << 0) != 0 { Some(intern.read_str(r)?) } else { None };
    let project_icon_revision = if mask & (1 << 1) != 0 { Some(intern.read_str(r)?) } else { None };
    let project_custom_icon_revision =
        if mask & (1 << 2) != 0 { Some(intern.read_str(r)?) } else { None };
    let project_kind = if mask & (1 << 3) != 0 { Some(intern.read_str(r)?) } else { None };
    Ok(ProjectDescriptor {
        project_id,
        project_display_name,
        project_custom_name,
        project_icon_revision,
        project_custom_icon_revision,
        project_root_path,
        project_kind,
    })
}

pub(super) fn read_project_placement(
    r: &mut ByteReader<'_>,
    intern: &mut InternDecoder,
) -> Result<ProjectPlacement, &'static str> {
    let mask = r.u8()?;
    let project_key = if mask & (1 << 0) != 0 { Some(intern.read_str(r)?) } else { None };
    let project_name = if mask & (1 << 1) != 0 { Some(intern.read_str(r)?) } else { None };
    let workspace_name = if mask & (1 << 2) != 0 { Some(intern.read_str(r)?) } else { None };
    let id = if mask & (1 << 3) != 0 { Some(intern.read_str(r)?) } else { None };
    let name = if mask & (1 << 4) != 0 { Some(intern.read_str(r)?) } else { None };
    let path = if mask & (1 << 5) != 0 { Some(intern.read_str(r)?) } else { None };
    let cwd = if mask & (1 << 6) != 0 { Some(intern.read_str(r)?) } else { None };
    let checkout = if mask & (1 << 7) != 0 {
        Some(Checkout { main_repo_root: Some(intern.read_str(r)?) })
    } else {
        None
    };
    Ok(ProjectPlacement {
        project_key,
        project_name,
        workspace_name,
        id,
        name,
        path,
        cwd,
        checkout,
    })
}

pub(super) fn read_forge_runtime(
    r: &mut ByteReader<'_>,
    intern: &mut InternDecoder,
) -> Result<ForgeRuntime, &'static str> {
    if r.u8()? == 0 {
        return Ok(ForgeRuntime { pull_request: None });
    }
    let f = r.u8()?;
    let number = if f & (1 << 0) != 0 { Some(r.varuint()?) } else { None };
    let is_merged = f & (1 << 1) != 0;
    let is_draft = if f & (1 << 2) != 0 { Some(f & (1 << 3) != 0) } else { None };
    let url = intern.read_str(r)?;
    let title = r.raw_str()?;
    let state = intern.read_str(r)?;
    let base_ref_name = intern.read_str(r)?;
    let head_ref_name = intern.read_str(r)?;
    let mergeable = if f & (1 << 4) != 0 { Some(intern.read_str(r)?) } else { None };
    let checks = if f & (1 << 5) != 0 {
        let count = r.varuint()? as usize;
        let mut out = Vec::with_capacity(count.min(256));
        for _ in 0..count {
            let cf = r.u8()?;
            let name = intern.read_str(r)?;
            let status = intern.read_str(r)?;
            let curl = if cf & 1 != 0 { Some(intern.read_str(r)?) } else { None };
            let duration = if cf & 2 != 0 { Some(intern.read_str(r)?) } else { None };
            out.push(PullRequestCheck { name, status, url: curl, duration });
        }
        Some(out)
    } else {
        None
    };
    let checks_status = if f & (1 << 6) != 0 { Some(intern.read_str(r)?) } else { None };
    let review_decision = if f & (1 << 7) != 0 { Some(intern.read_str(r)?) } else { None };
    Ok(ForgeRuntime {
        pull_request: Some(Box::new(PullRequest {
            number,
            url,
            title,
            state,
            base_ref_name,
            head_ref_name,
            is_merged,
            is_draft,
            mergeable,
            checks,
            checks_status,
            review_decision,
        })),
    })
}

#[inline]
pub(super) fn read_usage(r: &mut ByteReader<'_>) -> Result<AgentUsage, &'static str> {
    let mask = r.u8()?;
    Ok(AgentUsage {
        input_tokens: if mask & (1 << 0) != 0 { Some(r.varuint()?) } else { None },
        output_tokens: if mask & (1 << 1) != 0 { Some(r.varuint()?) } else { None },
        cache_read_input_tokens: if mask & (1 << 2) != 0 { Some(r.varuint()?) } else { None },
        total_cost_usd: if mask & (1 << 3) != 0 { Some(r.f64()?) } else { None },
        context_window_used_tokens: if mask & (1 << 4) != 0 { Some(r.varuint()?) } else { None },
        context_window_max_tokens: if mask & (1 << 5) != 0 { Some(r.varuint()?) } else { None },
    })
}

fn read_tool_call_detail(
    r: &mut ByteReader<'_>,
    intern: &mut InternDecoder,
) -> Result<ToolCallDetail, &'static str> {
    let kind = intern.read_str(r)?;
    let mask = r.varuint()?;
    let mut d = ToolCallDetail { kind, ..Default::default() };
    if mask & (1 << 0) != 0 { d.command = Some(r.raw_str()?); }
    if mask & (1 << 1) != 0 {
        let mode = r.u8()?;
        d.output = if mode == 0 {
            Some(r.raw_str()?)
        } else {
            let v = read_tpv(r, intern, 0)?;
            if v.is_null() { None } else { Some(format_readable_value(&v)) }
        };
    }
    if mask & (1 << 2) != 0 { d.exit_code = Some(r.varsint()?); }
    if mask & (1 << 3) != 0 { d.file_path = Some(intern.read_str(r)?); }
    if mask & (1 << 4) != 0 { d.path = Some(intern.read_str(r)?); }
    if mask & (1 << 5) != 0 { d.old_string = Some(r.raw_str()?); }
    if mask & (1 << 6) != 0 { d.new_string = Some(r.raw_str()?); }
    if mask & (1 << 7) != 0 { d.unified_diff = Some(r.raw_str()?); }
    if mask & (1 << 8) != 0 { d.content = Some(r.raw_str()?); }
    if mask & (1 << 9) != 0 { d.result = Some(r.raw_str()?); }
    if mask & (1 << 10) != 0 { d.query = Some(r.raw_str()?); }
    if mask & (1 << 11) != 0 { d.pattern = Some(r.raw_str()?); }
    if mask & (1 << 12) != 0 { d.url = Some(intern.read_str(r)?); }
    if mask & (1 << 13) != 0 { d.text = Some(r.raw_str()?); }
    if mask & (1 << 14) != 0 { d.summary = Some(r.raw_str()?); }
    if mask & (1 << 15) != 0 { d.label = Some(intern.read_str(r)?); }
    if mask & (1 << 16) != 0 { d.description = Some(r.raw_str()?); }
    if mask & (1 << 17) != 0 { d.sub_agent_type = Some(intern.read_str(r)?); }
    if mask & (1 << 18) != 0 { d.child_session_id = Some(intern.read_str(r)?); }
    if mask & (1 << 19) != 0 { d.branch_name = Some(intern.read_str(r)?); }
    if mask & (1 << 20) != 0 { d.icon = Some(intern.read_str(r)?); }
    if mask & (1 << 21) != 0 {
        let v = read_tpv(r, intern, 0)?;
        if !v.is_null() {
            d.input = Some(ToolInput::from(v));
        }
    }
    Ok(d)
}

pub(super) fn read_timeline_item(
    r: &mut ByteReader<'_>,
    intern: &mut InternDecoder,
) -> Result<TimelineItem, &'static str> {
    match r.u8()? {
        0 => {
            let flags = r.u8()?;
            let text = r.raw_str()?;
            let message_id = if flags & 1 != 0 { Some(intern.read_str(r)?) } else { None };
            let client_message_id = if flags & 2 != 0 { Some(intern.read_str(r)?) } else { None };
            let images = if flags & 4 != 0 {
                let count = (r.varuint()? as usize).min(256);
                let mut imgs = Vec::with_capacity(count);
                for _ in 0..count {
                    let id = intern.read_str(r)?;
                    let file_name = intern.read_str(r)?;
                    let mime_type = intern.read_str(r)?;
                    let size = r.varuint()?;
                    let path = intern.read_str(r)?;
                    imgs.push(crate::protocol::UploadedImage {
                        id,
                        file_name,
                        mime_type,
                        size,
                        path,
                    });
                }
                imgs
            } else {
                Vec::new()
            };
            Ok(TimelineItem::UserMessage {
                text,
                message_id,
                client_message_id,
                images,
            })
        }
        1 => {
            let flags = r.u8()?;
            let text = r.raw_str()?;
            let message_id = if flags & 1 != 0 { Some(intern.read_str(r)?) } else { None };
            Ok(TimelineItem::AssistantMessage { text, message_id })
        }
        2 => Ok(TimelineItem::Reasoning { text: r.raw_str()? }),
        3 => {
            let flags = r.u8()?;
            let call_id = intern.read_str(r)?;
            let name = intern.read_str(r)?;
            let status = intern.read_str(r)?;
            let mcp = if flags & 1 != 0 {
                Some(McpTool { server: intern.read_str(r)?, tool: intern.read_str(r)? })
            } else {
                None
            };
            let error = if flags & 2 != 0 { Some(read_tpv(r, intern, 0)?) } else { None };
            let detail = if flags & 4 != 0 { Some(read_tool_call_detail(r, intern)?) } else { None };
            let metadata = if flags & 8 != 0 { Some(read_tpv(r, intern, 0)?) } else { None };
            Ok(TimelineItem::ToolCall {
                call_id,
                name,
                mcp,
                status,
                error,
                detail,
                metadata,
            })
        }
        4 => {
            let count = r.varuint()? as usize;
            let mut items = Vec::with_capacity(count.min(1024));
            for _ in 0..count {
                let f = r.u8()?;
                let text = r.raw_str()?;
                let status = if f & 2 != 0 { Some(intern.read_str(r)?) } else { None };
                items.push(TodoItem { text, completed: f & 1 != 0, status });
            }
            Ok(TimelineItem::Todo { items })
        }
        5 => Ok(TimelineItem::Error { message: r.raw_str()? }),
        6 => Ok(TimelineItem::Notification {
            level: intern.read_str(r)?,
            message: r.raw_str()?,
        }),
        7 => Ok(TimelineItem::Compaction { status: intern.read_str(r)?, trigger: None, pre_tokens: None, post_tokens: None }),
        8 => Ok(TimelineItem::ProviderSwitch {
            from_provider: intern.read_str(r)?,
            to_provider: intern.read_str(r)?,
        }),
        9 => Ok(TimelineItem::Plugin {
            id: intern.read_str(r)?,
            plugin_id: intern.read_str(r)?,
            kind: intern.read_str(r)?,
            data: read_tpv(r, intern, 0)?,
        }),
        10 => {
            let _ = read_tpv(r, intern, 0)?;
            Ok(TimelineItem::Other)
        }
        _ => Err("invalid timeline item kind"),
    }
}

pub(super) fn read_agent_metrics(
    r: &mut ByteReader<'_>,
    intern: &mut InternDecoder,
) -> Result<Vec<AgentMetric>, &'static str> {
    let count = r.varuint()? as usize;
    if count > 256 {
        return Err("too many agent metrics");
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let flags = r.u8()?;
        let label = intern.read_str(r)?;
        let value = r.raw_str()?;
        let tone = if flags & 1 != 0 { Some(intern.read_str(r)?) } else { None };
        out.push(AgentMetric { label, value, tone });
    }
    Ok(out)
}

#[inline(always)]
pub(super) fn read_compact_status_arc(
    r: &mut ByteReader<'_>,
    intern: &mut InternDecoder,
) -> Result<Arc<str>, &'static str> {
    static STATUS_ARCS: OnceLock<[Arc<str>; 14]> = OnceLock::new();
    let code = r.u8()?;
    if (code as usize) < COMPACT_STATUS.len() {
        let arcs = STATUS_ARCS.get_or_init(|| std::array::from_fn(|i| Arc::from(COMPACT_STATUS[i])));
        return Ok(Arc::clone(&arcs[code as usize]));
    }
    if code == 0xff {
        return intern.read_arc(r);
    }
    Err("invalid compact status code")
}

#[inline(always)]
pub(super) fn read_compact_status_ref<'a>(
    r: &mut ByteReader<'a>,
    intern: &mut InternDecoder,
) -> Result<InternSlotRef<'a>, &'static str> {
    let code = r.u8()?;
    if (code as usize) < COMPACT_STATUS.len() {
        return Ok(InternSlotRef::Static(COMPACT_STATUS[code as usize]));
    }
    if code == 0xff {
        return intern.read_ref(r);
    }
    Err("invalid compact status code")
}
