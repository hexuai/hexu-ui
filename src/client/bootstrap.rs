#[cfg(test)]
mod tests;

use super::next_req_id;
use super::requests::{PluginRpcRequest, Requests, ScheduleRequest};
use crate::plugins::PluginListItem;
use crate::protocol::{
    ProjectDescriptor, build_daemon_get_status, build_get_daemon_config,
    build_get_providers_snapshot, build_plugin_list, build_plugin_rpc_invoke,
    build_project_icon_get, build_schedule_list,
};
use serde_json::json;
use std::collections::HashSet;

pub(super) const AUX_PROVIDERS: u8 = 1 << 0;
pub(super) const AUX_DAEMON_STATUS: u8 = 1 << 1;
pub(super) const AUX_DAEMON_CONFIG: u8 = 1 << 2;
pub(super) const AUX_PLUGINS: u8 = 1 << 3;
pub(super) const AUX_SCHEDULES: u8 = 1 << 4;
const AUX_SUBSCRIPTIONS: u8 = 1 << 5;
const AUX_ALIASES: u8 = 1 << 6;

pub(super) const PLUGIN_BOOTSTRAP: u8 = AUX_PLUGINS | AUX_SUBSCRIPTIONS | AUX_ALIASES;

pub(super) fn plugin_bootstrap(requests: &mut Requests, plugins: &[PluginListItem]) -> Vec<String> {
    requests.manager_plugin_id = plugins
        .iter()
        .find(|plugin| plugin.is_running(crate::manager::PLUGIN))
        .map(|plugin| plugin.id.clone());
    let mut out = Vec::new();
    for (bit, canonical_id, method) in [
        (AUX_SUBSCRIPTIONS, "subscriptions", "subscriptions.state"),
        (AUX_ALIASES, "alias", "settings.aliases.read"),
    ] {
        let Some(actual_id) = plugins
            .iter()
            .find(|plugin| plugin.is_running(canonical_id))
            .map(|plugin| plugin.id.as_str())
        else {
            requests.aux_bootstrap_done &= !bit;
            continue;
        };
        if requests.aux_bootstrap_done & bit != 0 {
            continue;
        }
        requests.aux_bootstrap_done |= bit;
        let request_id = next_req_id("prpc");
        requests.plugin_rpcs.insert(request_id.clone(), PluginRpcRequest {
            plugin_id: actual_id.into(),
            method: method.into(),
            refresh_usage: false,
        });
        let input = if bit == AUX_SUBSCRIPTIONS { json!({ "refreshUsage": false }) } else { json!({}) };
        out.push(build_plugin_rpc_invoke(&request_id, actual_id, method, input));
    }
    out
}

pub(super) fn append_missing_aux_bootstrap(requests: &mut Requests, out: &mut Vec<String>, force_all: bool) {
    let need = |bit: u8| force_all || (requests.aux_bootstrap_done & bit) == 0;
    if need(AUX_PROVIDERS) {
        out.push(build_get_providers_snapshot(&next_req_id("prov")));
    }
    if need(AUX_DAEMON_STATUS) {
        out.push(build_daemon_get_status(&next_req_id("status")));
    }
    if need(AUX_DAEMON_CONFIG) {
        out.push(build_get_daemon_config(&next_req_id("dcfg")));
    }
    if need(AUX_PLUGINS) {
        out.push(build_plugin_list(&next_req_id("plist")));
    }
    if need(AUX_SCHEDULES) {
        let sched_req = next_req_id("sched_list");
        requests
            .schedules
            .insert(sched_req.clone(), ScheduleRequest::List);
        out.push(build_schedule_list(&sched_req));
    }
}

/// Computes `project.icon.get.request` follow-ups for projects whose icons are missing or changed,
/// plus project IDs whose previously cached icons were removed.
pub(super) fn plan_project_icon_fetches(
    projects: &[ProjectDescriptor],
    requests: &mut Requests,
) -> (Vec<String>, Vec<String>) {
    let active_ids: HashSet<&str> = projects
        .iter()
        .filter(|prj| !prj.project_id.is_empty())
        .map(|prj| prj.project_id.as_str())
        .collect();
    let mut cleared = Vec::new();
    requests.project_icon_revisions.retain(|pid, _| {
        let keep = active_ids.contains(pid.as_str());
        if !keep {
            cleared.push(pid.clone());
        }
        keep
    });
    requests
        .pending_project_icon_revisions
        .retain(|pid, _| active_ids.contains(pid.as_str()));

    let mut follow_ups = Vec::new();
    for prj in projects {
        if prj.project_id.is_empty() {
            continue;
        }
        if let Some(rev) = prj.icon_revision_key() {
            if requests.project_icon_revisions.get(&prj.project_id) != Some(&rev) {
                requests
                    .pending_project_icon_revisions
                    .insert(prj.project_id.clone(), rev);
                follow_ups.push(build_project_icon_get(&next_req_id("picon"), &prj.project_id));
            }
        } else {
            requests.pending_project_icon_revisions.remove(&prj.project_id);
            if requests.project_icon_revisions.remove(&prj.project_id).is_some() {
                cleared.push(prj.project_id.clone());
            }
        }
    }
    (follow_ups, cleared)
}

/// The mean colour of an icon, in which strong colours count more than greys.
pub(super) fn project_icon_color(bytes: &[u8], svg: bool) -> Option<egui::Color32> {
    let mut total = 0u64;
    let mut sum = [0u64; 3];
    let mut sample = |rgb: [u8; 3], alpha: u8| {
        let [r, g, b] = rgb;
        let chroma = r.max(g).max(b) - r.min(g).min(b);
        let weight = u64::from(alpha) * (1 + u64::from(chroma).pow(2));
        total += weight;
        for (sum, channel) in sum.iter_mut().zip(rgb) {
            *sum += weight * u64::from(channel);
        }
    };
    const SIZE: u32 = 32;
    if svg {
        use resvg::{tiny_skia, usvg};
        let options = usvg::Options {
            image_href_resolver: usvg::ImageHrefResolver {
                resolve_string: Box::new(|_, _| None),
                ..Default::default()
            },
            ..Default::default()
        };
        let tree = usvg::Tree::from_data(bytes, &options).ok()?;
        let scale = SIZE as f32 / tree.size().width().max(tree.size().height());
        let mut pixmap = tiny_skia::Pixmap::new(SIZE, SIZE)?;
        resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
        for pixel in pixmap.pixels() {
            let pixel = pixel.demultiply();
            sample([pixel.red(), pixel.green(), pixel.blue()], pixel.alpha());
        }
    } else {
        let image = image::load_from_memory(bytes).ok()?.thumbnail(SIZE, SIZE).into_rgba8();
        for pixel in image.pixels() {
            let [r, g, b, a] = pixel.0;
            sample([r, g, b], a);
        }
    }
    (total > 0).then(|| {
        let [r, g, b] = sum.map(|channel| (channel / total) as u8);
        egui::Color32::from_rgb(r, g, b)
    })
}
