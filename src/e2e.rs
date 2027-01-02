//! Opt-in loopback E2E introspection and test bridge.
//!
//! Disabled with zero runtime overhead unless `HEXU_UI_E2E_PORT` is set in the
//! environment. When enabled, binds strictly to `127.0.0.1:<port>` and serves
//! lightweight HTTP/1.1 JSON endpoints for automated desktop UI E2E suites.

#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, Ordering};

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Returns true only when the opt-in E2E bridge is active for this process.
#[inline]
pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
mod stub {
    pub fn begin_frame() {}
    pub fn record_rect(_name: &str, _rect: egui::Rect) {}
    pub fn record_segmented(_track: egui::Rect, _selected: Option<egui::Rect>, _label: &str) {}
}

#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
pub use stub::{begin_frame, record_rect, record_segmented};

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
mod imp {
    use super::ACTIVE;
    use crate::bug_reports::log_health::{Finding, Severity};
    use crate::config::{DensityPreset, SendBehavior};
    use crate::crash::Component;
    use crate::desktop_dnd::PositionedDrop;
    use crate::state::{ActiveView, AppState, ConnectionState, ExplorerTab, SidebarGrouping, TimelineRowKind};
    use crate::tabs_layout::PaneContent;
    use crate::theme::ThemeKind;
    use crate::toast::Toast;
    use crossbeam_channel::{Receiver, Sender};
    use serde_json::{Value, json};
    use sha2::{Digest as _, Sha256};
    use std::collections::BTreeMap;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Duration;

    const MAX_BODY_BYTES: usize = 256 * 1024;
    const REPLY_TIMEOUT: Duration = Duration::from_secs(15);

    #[derive(Clone, Default)]
    struct FrameGeometry {
        rects: BTreeMap<String, [f32; 4]>,
        segmented: Vec<Value>,
    }

    fn geometry() -> &'static Mutex<FrameGeometry> {
        static GEO: OnceLock<Mutex<FrameGeometry>> = OnceLock::new();
        GEO.get_or_init(|| Mutex::new(FrameGeometry::default()))
    }

    /// Resets per-frame segmented control checks before UI layout begins.
    /// Semantic layout rects are updated in place so retained-cache frames keep valid geometry.
    pub fn begin_frame() {
        if !super::is_active() {
            return;
        }
        if let Ok(mut geo) = geometry().lock() {
            geo.segmented.clear();
        }
    }

    /// Records a semantic layout rectangle (logical egui points) for E2E targeting.
    pub fn record_rect(name: &str, rect: egui::Rect) {
        if !super::is_active() || !rect.is_finite() || rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        if let Ok(mut geo) = geometry().lock() {
            geo.rects.insert(
                name.to_owned(),
                [rect.min.x, rect.min.y, rect.width(), rect.height()],
            );
        }
    }

    /// Records a rendered segmented control track and selected cell to check highlight alignment.
    pub fn record_segmented(track: egui::Rect, selected: Option<egui::Rect>, label: &str) {
        if !super::is_active() || !track.is_finite() {
            return;
        }
        let aligned = selected.is_some_and(|cell| {
            cell.min.x >= track.min.x - 1.5
                && cell.max.x <= track.max.x + 1.5
                && cell.min.y >= track.min.y - 1.5
                && cell.max.y <= track.max.y + 1.5
                && cell.width() > 4.0
                && cell.height() > 4.0
        });
        let entry = json!({
            "label": label,
            "track": [track.min.x, track.min.y, track.width(), track.height()],
            "selected": selected.map(|c| [c.min.x, c.min.y, c.width(), c.height()]),
            "aligned": aligned,
        });
        if let Ok(mut geo) = geometry().lock() {
            if geo.segmented.len() < 64 {
                geo.segmented.push(entry);
            }
        }
    }

    enum BridgeReq {
        Health,
        State,
        Screenshot { path: PathBuf },
        Op(Value),
    }

    struct BridgeJob {
        req: BridgeReq,
        reply: Sender<Result<Value, String>>,
    }

    pub struct Bridge {
        jobs: Receiver<BridgeJob>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        addr: SocketAddr,
    }

    impl Bridge {
        /// Starts the loopback E2E HTTP bridge when `HEXU_UI_E2E_PORT` is configured.
        pub fn start_from_env(ctx: egui::Context) -> Option<Self> {
            let port_raw = std::env::var("HEXU_UI_E2E_PORT").ok()?;
            let port: u16 = port_raw.trim().parse().ok()?;
            let listener = match TcpListener::bind(("127.0.0.1", port)) {
                Ok(l) => l,
                Err(err) => {
                    log::error!("e2e bridge failed to bind 127.0.0.1:{port}: {err}");
                    return None;
                }
            };
            let addr = listener.local_addr().ok()?;
            let _ = listener.set_nonblocking(true);
            ACTIVE.store(true, Ordering::Relaxed);
            if let Ok(file) = std::env::var("HEXU_UI_E2E_PORT_FILE") {
                let _ = std::fs::write(file, addr.port().to_string());
            }
            let (tx, rx) = crossbeam_channel::bounded::<BridgeJob>(64);
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let _ = std::thread::Builder::new()
                .name("hexu-ui-e2e-bridge".into())
                .spawn(move || serve_loop(listener, tx, ctx, stop_bg));
            log::info!("hexu-ui E2E bridge listening on http://{addr}");
            Some(Self { jobs: rx, stop, addr })
        }

        pub fn poll(&self, ctx: &egui::Context, state: &mut AppState) {
            while let Ok(job) = self.jobs.try_recv() {
                match job.req {
                    BridgeReq::Health => {
                        let res = Ok(snapshot_health(ctx, state, self.addr));
                        let _ = job.reply.send(res);
                    }
                    BridgeReq::State => {
                        let res = Ok(snapshot_state(ctx, state));
                        let _ = job.reply.send(res);
                    }
                    BridgeReq::Screenshot { path } => {
                        let reply = job.reply;
                        ctx.request_screenshot(move |image| {
                            let result = write_screenshot(&path, &image);
                            let _ = reply.send(result);
                        });
                        ctx.request_repaint();
                    }
                    BridgeReq::Op(body) => {
                        let res = apply_op(ctx, state, &body);
                        ctx.request_repaint();
                        let _ = job.reply.send(res);
                    }
                }
            }
        }
    }

    impl Drop for Bridge {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            ACTIVE.store(false, Ordering::Relaxed);
        }
    }

    fn serve_loop(
        listener: TcpListener,
        tx: Sender<BridgeJob>,
        ctx: egui::Context,
        stop: Arc<std::sync::atomic::AtomicBool>,
    ) {
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let tx = tx.clone();
                    let ctx = ctx.clone();
                    let _ = std::thread::Builder::new()
                        .name("hexu-ui-e2e-conn".into())
                        .spawn(move || handle_http(stream, tx, ctx));
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(8));
                }
                Err(_) => break,
            }
        }
    }

    fn handle_http(mut stream: TcpStream, tx: Sender<BridgeJob>, ctx: egui::Context) {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

        let mut reader = BufReader::new(match stream.try_clone() {
            Ok(s) => s,
            Err(_) => return,
        });
        let mut req_line = String::new();
        if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("");
        let mut content_length: usize = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    content_length = v.trim().parse().unwrap_or(0).min(MAX_BODY_BYTES);
                }
            }
        }
        let mut body = vec![0u8; content_length];
        if content_length > 0 && reader.read_exact(&mut body).is_err() {
            write_http(&mut stream, 400, &json!({"ok": false, "error": "short body"}));
            return;
        }

        let req = match (method, path) {
            ("GET", "/health") => BridgeReq::Health,
            ("GET", "/state") => BridgeReq::State,
            ("POST", "/screenshot") => {
                let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let Some(path_str) = parsed.get("path").and_then(Value::as_str) else {
                    write_http(&mut stream, 400, &json!({"ok": false, "error": "missing path"}));
                    return;
                };
                BridgeReq::Screenshot { path: PathBuf::from(path_str) }
            }
            ("POST", "/op") => {
                let parsed: Value = match serde_json::from_slice(&body) {
                    Ok(v) => v,
                    Err(err) => {
                        write_http(&mut stream, 400, &json!({"ok": false, "error": err.to_string()}));
                        return;
                    }
                };
                BridgeReq::Op(parsed)
            }
            _ => {
                write_http(&mut stream, 404, &json!({"ok": false, "error": "not found"}));
                return;
            }
        };

        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        if tx.send(BridgeJob { req, reply: reply_tx }).is_err() {
            write_http(&mut stream, 503, &json!({"ok": false, "error": "bridge closed"}));
            return;
        }
        ctx.request_repaint();
        match reply_rx.recv_timeout(REPLY_TIMEOUT) {
            Ok(Ok(val)) => write_http(&mut stream, 200, &val),
            Ok(Err(err)) => write_http(&mut stream, 400, &json!({"ok": false, "error": err})),
            Err(_) => write_http(&mut stream, 504, &json!({"ok": false, "error": "ui thread timeout"})),
        }
    }

    fn write_http(stream: &mut TcpStream, status: u16, body: &Value) {
        let reason = match status {
            200 => "OK",
            400 => "Bad Request",
            404 => "Not Found",
            503 => "Service Unavailable",
            504 => "Gateway Timeout",
            _ => "Error",
        };
        let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
        let header = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(&payload);
        let _ = stream.flush();
    }

    fn write_screenshot(path: &PathBuf, image: &egui::ColorImage) -> Result<Value, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let [w, h] = image.resolution().map(|n| n as u32);
        let raw = image.as_raw();
        image::save_buffer(path, raw, w, h, image::ColorType::Rgba8).map_err(|e| e.to_string())?;

        // Compute deterministic pixel statistics to assert non-blank frames and theme luminance.
        let total = (w as usize).saturating_mul(h as usize).max(1);
        let step = (total / 16_384).max(1);
        let mut r_sum = 0.0_f64;
        let mut g_sum = 0.0_f64;
        let mut b_sum = 0.0_f64;
        let mut luma_sum = 0.0_f64;
        let mut luma_sq = 0.0_f64;
        let mut samples = 0usize;
        let mut first_rgb: Option<[u8; 3]> = None;
        let mut diff_from_first = 0usize;
        for idx in (0..total).step_by(step) {
            let base = idx * 4;
            if base + 3 >= raw.len() {
                break;
            }
            let r = raw[base];
            let g = raw[base + 1];
            let b = raw[base + 2];
            if let Some(f) = first_rgb {
                if r.abs_diff(f[0]) > 4 || g.abs_diff(f[1]) > 4 || b.abs_diff(f[2]) > 4 {
                    diff_from_first += 1;
                }
            } else {
                first_rgb = Some([r, g, b]);
            }
            let luma = 0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b);
            r_sum += f64::from(r);
            g_sum += f64::from(g);
            b_sum += f64::from(b);
            luma_sum += luma;
            luma_sq += luma * luma;
            samples += 1;
        }
        let n = samples.max(1) as f64;
        let mean_luma = luma_sum / n;
        let var = (luma_sq / n - mean_luma * mean_luma).max(0.0);
        let std_dev = var.sqrt();
        let non_uniform_ratio = diff_from_first as f64 / n;
        let mut hasher = Sha256::new();
        hasher.update(raw);
        let digest: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();

        Ok(json!({
            "ok": true,
            "path": path.to_string_lossy(),
            "width": w,
            "height": h,
            "avgRgb": [(r_sum / n).round(), (g_sum / n).round(), (b_sum / n).round()],
            "meanLuminance": (mean_luma * 100.0).round() / 100.0,
            "stdDev": (std_dev * 100.0).round() / 100.0,
            "nonUniformRatio": (non_uniform_ratio * 10000.0).round() / 10000.0,
            "sha256": digest,
        }))
    }

    fn rgb(c: egui::Color32) -> [u8; 3] {
        let [r, g, b, _] = c.to_array();
        [r, g, b]
    }

    fn snapshot_health(ctx: &egui::Context, state: &AppState, addr: SocketAddr) -> Value {
        json!({
            "ok": true,
            "pid": std::process::id(),
            "addr": addr.to_string(),
            "frameCount": ctx.cumulative_frame_nr(),
            "connected": matches!(state.connection, ConnectionState::Connected(_)),
            "gpu": state.frame_stats.gpu,
        })
    }

    fn read_terminal_preview(state: &AppState) -> String {
        #[cfg(hexu_ui_ghostty)]
        {
            if let Some(grid) = &state.terminal_dock.grid {
                let rows = state.terminal_dock.size.map_or(24, |(r, _)| r).min(40);
                let mut lines = Vec::new();
                for row in 0..rows {
                    if let Some(line) = grid.logical_line(0, row) {
                        let trimmed = line.text.trim_end();
                        if !trimmed.is_empty() {
                            lines.push(trimmed.to_owned());
                        }
                    }
                }
                return lines.join("\n");
            }
        }
        String::new()
    }

    fn snapshot_state(ctx: &egui::Context, state: &AppState) -> Value {
        let (conn_state, conn_reason, server_info) = match &state.connection {
            ConnectionState::Connecting(u) => ("connecting", Some(u.clone()), Value::Null),
            ConnectionState::Connected(info) => (
                "connected",
                None,
                json!({
                    "serverId": info.server_id,
                    "hostname": info.hostname,
                    "version": info.version,
                }),
            ),
            ConnectionState::Disconnected(reason) => ("disconnected", Some(reason.clone()), Value::Null),
        };

        let workspaces: Vec<Value> = state
            .sorted_workspace_ids
            .iter()
            .filter_map(|id| state.workspaces.get(id))
            .map(|ws| {
                json!({
                    "id": ws.id,
                    "name": ws.name,
                    "title": ws.title,
                    "displayName": ws.display_name(),
                    "projectId": ws.project_id,
                    "pinned": state.pinned_ids.contains(&ws.id) || ws.pinned_at.is_some(),
                    "directory": ws.directory(),
                    "status": ws.status,
                })
            })
            .collect();

        let agents: Vec<Value> = state
            .sorted_agent_ids
            .iter()
            .filter_map(|id| state.agents.get(id))
            .map(|entry| {
                let s = &entry.snapshot;
                json!({
                    "id": s.id,
                    "title": s.title,
                    "workspaceId": s.workspace_id,
                    "provider": s.provider,
                    "model": s.model,
                    "modeId": s.current_mode_id,
                    "thinkingOptionId": s.effective_thinking_option_id.as_ref().or(s.thinking_option_id.as_ref()),
                    "status": s.status,
                    "requiresAttention": s.requires_attention,
                    "pendingPermissionsCount": s.pending_permissions.as_ref().map_or(0, Vec::len),
                })
            })
            .collect();

        let selected_tl = state
            .selected_agent_id
            .as_deref()
            .and_then(|id| state.timelines.get(id));
        let (tl_loaded, tl_rows, user_msgs, assistant_msgs, tool_calls) = match selected_tl {
            Some(tl) => {
                let mut users = Vec::new();
                let mut assistants = Vec::new();
                let mut tools = 0usize;
                for row in &tl.rows {
                    match &row.kind {
                        TimelineRowKind::User { text, .. } => users.push(text.clone()),
                        TimelineRowKind::Assistant { md, .. } => assistants.push(md.source.clone()),
                        TimelineRowKind::ToolCall { .. } => tools += 1,
                        _ => {}
                    }
                }
                (tl.loaded, tl.rows.len(), users, assistants, tools)
            }
            None => (false, 0, Vec::new(), Vec::new(), 0),
        };

        let pending_perms: Vec<Value> = state
            .selected_agent_id
            .as_deref()
            .and_then(|id| state.agents.get(id))
            .map(|a| {
                a.snapshot
                    .pending_permissions
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .map(|p| {
                        json!({
                            "requestId": p.id,
                            "name": p.name,
                            "kind": p.kind,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let questions = state
            .selected_agent_id
            .as_deref()
            .and_then(|id| state.question_queue.manager_list(id))
            .unwrap_or_else(|| json!([]));

        let steer_items = state
            .selected_agent_id
            .as_deref()
            .and_then(|id| state.steer_queue.manager_items(id))
            .unwrap_or_else(|| json!([]));

        let split_info = match &state.split_layout {
            Some(layout) => {
                let panes: Vec<Value> = layout
                    .pane_ids()
                    .into_iter()
                    .map(|pid| {
                        let content = layout.content_of_pane(pid).map(|c| match c {
                            PaneContent::Agent { id } => json!({"kind": "agent", "id": id}),
                            PaneContent::Terminal { id, workspace_id } => json!({"kind": "terminal", "id": id, "workspaceId": workspace_id}),
                            PaneContent::Browser { id } => json!({"kind": "browser", "id": id}),
                            PaneContent::Cua { workspace_id } => json!({"kind": "cua", "workspaceId": workspace_id}),
                            PaneContent::File { id } => json!({"kind": "file", "id": id}),
                            PaneContent::Hive { workspace_id } => json!({"kind": "hive", "workspaceId": workspace_id}),
                            PaneContent::Arena { workspace_id } => json!({"kind": "arena", "workspaceId": workspace_id}),
                            PaneContent::Unknown => json!({"kind": "unknown"}),
                        });
                        json!({"id": pid, "content": content})
                    })
                    .collect();
                json!({
                    "isSplit": true,
                    "paneCount": panes.len(),
                    "activePane": layout.active_pane,
                    "maximizedPane": layout.maximized_pane(),
                    "panes": panes,
                })
            }
            None => json!({
                "isSplit": false,
                "paneCount": 1,
                "activePane": null,
                "maximizedPane": null,
                "panes": [],
            }),
        };

        let viewport = ctx.input(|i| i.viewport().clone());
        let screen_rect = ctx.content_rect();
        let (rects, segmented) = geometry()
            .lock()
            .map(|g| (g.rects.clone(), g.segmented.clone()))
            .unwrap_or_default();

        let findings: Vec<Value> = state
            .bug_reports
            .log_health
            .snapshot
            .findings
            .iter()
            .map(|f| {
                json!({
                    "component": f.component_label(),
                    "severity": f.severity().label(),
                    "message": f.message,
                    "count": f.count,
                })
            })
            .collect();

        let plugins: Vec<Value> = state
            .plugins
            .iter()
            .map(|p| {
                json!({
                    "id": p.id,
                    "enabled": p.enabled,
                    "status": p.status,
                })
            })
            .collect();

        let groups: Vec<Value> = state
            .tab_groups
            .groups
            .iter()
            .map(|g| {
                json!({
                    "id": g.id,
                    "name": g.name,
                    "members": g.members,
                    "collapsed": g.collapsed,
                })
            })
            .collect();

        // Apart from the rest, which is at the recursion limit of `json!`.
        let theme = json!({
            "configured": state.theme.name(),
            "isDark": state.palette.dark,
            "bgRgb": rgb(state.palette.surface0),
            "sidebarRgb": rgb(state.palette.surface_sidebar),
            "textRgb": rgb(state.palette.foreground),
            "accentRgb": rgb(state.palette.accent),
            "highContrast": state.palette.high_contrast,
            "eink": state.palette.eink,
            "win2k": state.palette.win2k,
            "winxp": state.palette.winxp,
            "macos9": state.palette.macos9,
            "nextstep": state.palette.workstation == Some(crate::workstation::Workstation::NextStep),
            "kde2": state.palette.workstation == Some(crate::workstation::Workstation::Kde2),
            "cde": state.palette.workstation == Some(crate::workstation::Workstation::Cde),
            "beos": state.palette.workstation == Some(crate::workstation::Workstation::BeOs),
            "glass": state.palette.glass.is_some(),
            "uiFontSize": state.config.ui_font_size,
            "codeFontSize": state.config.code_font_size,
            "zoom": ctx.zoom_factor(),
            "animateInterface": state.config.animate_interface,
            "soundEnabled": state.config.alerts.sound,
            "showFpsHud": state.frame_stats.show_hud,
            "density": format!("{:?}", state.config.density),
        });
        json!({
            "connected": matches!(state.connection, ConnectionState::Connected(_)),
            "connectionState": conn_state,
            "connectionReason": conn_reason,
            "daemonUrl": state.daemon_url,
            "serverInfo": server_info,
            "savedHosts": state.config.hosts.iter().map(|h| json!({"id": h.id, "label": h.label, "url": h.ws_url})).collect::<Vec<_>>(),
            "activeView": format!("{:?}", state.active_view),
            "selectedWorkspace": state.selected_workspace_id,
            "selectedAgent": state.selected_agent_id,
            "workspaces": workspaces,
            "agents": agents,
            "tabs": {
                "open": state.open_tabs,
                "workspaceTabs": state.workspace_tabs(),
                "pinned": state.tab_groups.pinned_tabs(),
                "groups": groups,
            },
            "split": split_info,
            "sidebar": {
                "shown": state.show_left_sidebar,
                "width": state.left_sidebar_width,
                "grouping": state.sidebar_grouping.label(),
                "filter": state.sidebar_filter,
                "focusMode": state.focus_mode,
                "zenMode": state.config.zen_mode,
            },
            "explorer": {
                "shown": state.show_right_explorer,
                "width": state.right_explorer_width,
                "tab": format!("{:?}", state.explorer.active_tab),
                "cwd": state.explorer.current_cwd,
                "diffLoaded": state.explorer.diff_loaded,
                "diffFilesCount": state.explorer.diff_files.len(),
                "filesLoaded": state.explorer.files_loaded,
                "filesCount": state.explorer.files.len(),
                "previewPath": state.explorer.preview_path,
                "previewLen": state.explorer.preview_content.len(),
                "overviewOpen": crate::ui::overview::is_open(state),
            },
            "composer": {
                "text": state.composer_text,
                "attachmentsCount": state.pasted_images.len(),
                "activeUploads": state.active_uploads.len(),
                "steerQueue": steer_items,
                "historyCursor": state.history_cursor,
                "wasEditing": state.was_editing,
            },
            "conversation": {
                "loaded": tl_loaded,
                "rowCount": tl_rows,
                "userMessages": user_msgs,
                "assistantMessages": assistant_msgs,
                "toolCallsCount": tool_calls,
                "pendingPermissions": pending_perms,
                "questions": questions,
                "findOpen": state.find.open,
                "findQuery": state.find.query,
            },
            "overlays": {
                "commandCenterOpen": state.command_center.open,
                "commandCenterQuery": state.command_center.query,
                "commandCenterScope": state.command_center.scope.label(),
                "toast": state.toast.as_ref().map(|t| t.text()),
                "updateReady": state.update_ready,
                "updateVersion": state.update_version,
                "yoloConfirmOpen": state.yolo_confirm_open,
                "lossQuestionOpen": state.loss_question.is_some(),
                "dropWorkspaceConfirmCount": state.drop_workspace_confirm.len(),
                "pluginLinkOpen": state.plugin_link.is_some(),
            },
            "theme": theme,
            "terminal": {
                "ghosttyEnabled": cfg!(hexu_ui_ghostty),
                "tabCount": state.terminal_tabs.entries.len(),
                "selectedId": state.terminal_tabs.selected,
                "ready": state.terminal_dock.ready,
                "contentRevision": state.terminal_dock.content_revision,
                "error": state.terminal_dock.error.as_ref().or(state.terminal_tabs.error.as_ref()),
                "findOpen": state.terminal_dock.find.open,
                "screenPreview": read_terminal_preview(state),
            },
            "plugins": {
                "listed": state.plugins_listed,
                "count": plugins.len(),
                "items": plugins,
                "aliasesCount": state.aliases.aliases.len(),
                "aliases": state.aliases.aliases,
                "subscriptionsCount": state.subscriptions.accounts.len(),
                "managerAvailable": state.manager_available(),
                "managerName": state.config.manager_name,
                "managerMemoryCount": state.manager.memory_count,
            },
            "bugReports": {
                "findingCount": findings.len(),
                "findings": findings,
                "formOpen": state.bug_reports.form.open,
                "formRepository": state.bug_reports.form.repository,
                "formText": state.bug_reports.form.text,
            },
            "window": {
                "contentSize": [screen_rect.width(), screen_rect.height()],
                "innerSize": viewport.inner_rect.map(|r| [r.width(), r.height()]),
                "outerPosition": viewport.outer_rect.map(|r| [r.min.x, r.min.y]),
                "maximized": viewport.maximized.unwrap_or(false),
                "minimized": viewport.minimized.unwrap_or(false),
                "focused": viewport.focused.unwrap_or(false),
                "pixelsPerPoint": ctx.pixels_per_point(),
                "nativePixelsPerPoint": viewport.native_pixels_per_point.unwrap_or(1.0),
                "title": state.last_window_title,
                "gpu": state.frame_stats.gpu,
                "frameCount": ctx.cumulative_frame_nr(),
                "emaCpuUs": state.frame_stats.ema_cpu_us,
            },
            "rects": rects,
            "segmentedControls": segmented,
        })
    }

    fn apply_op(ctx: &egui::Context, state: &mut AppState, body: &Value) -> Result<Value, String> {
        let op = body
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing op".to_owned())?;
        match op {
            "repaint" => {
                state.changes.everything();
                ctx.request_repaint();
                Ok(json!({"ok": true}))
            }
            "set_view" => {
                let raw = body.get("view").and_then(Value::as_str).ok_or("missing view")?;
                let view: ActiveView = serde_json::from_value(json!(raw))
                    .map_err(|e| format!("invalid view {raw}: {e}"))?;
                state.open_view(view);
                state.changes.everything();
                Ok(json!({"ok": true, "activeView": format!("{:?}", state.active_view)}))
            }
            "set_theme" => {
                let raw = body.get("theme").and_then(Value::as_str).ok_or("missing theme")?;
                let kind = ThemeKind::from_name(raw)
                    .or_else(|| serde_json::from_value::<ThemeKind>(json!(raw)).ok())
                    .ok_or_else(|| format!("unknown theme: {raw}"))?;
                state.set_theme(ctx, kind);
                state.changes.everything();
                Ok(json!({"ok": true, "theme": state.theme.name()}))
            }
            "open_settings_section" => {
                let name = body.get("section").and_then(Value::as_str).ok_or("missing section")?;
                state.open_view(ActiveView::Settings);
                let ok = crate::ui::settings::open_section_by_name(name, &mut state.config.settings_level);
                state.changes.everything();
                Ok(json!({"ok": ok}))
            }
            "set_explorer_tab" => {
                let raw = body.get("tab").and_then(Value::as_str).ok_or("missing tab")?;
                let tab: ExplorerTab = serde_json::from_value(json!(raw))
                    .map_err(|e| format!("invalid explorer tab {raw}: {e}"))?;
                state.show_right_explorer = true;
                state.focus_mode = false;
                state.explorer.active_tab = tab;
                state.sync_explorer_for_selected();
                state.changes.everything();
                Ok(json!({"ok": true, "tab": format!("{:?}", state.explorer.active_tab)}))
            }
            "toggle_overview" => {
                let open = body.get("open").and_then(Value::as_bool).unwrap_or(!crate::ui::overview::is_open(state));
                crate::ui::overview::set_open(state, open);
                state.overview_over = open;
                state.changes.everything();
                Ok(json!({"ok": true, "overviewOpen": crate::ui::overview::is_open(state)}))
            }
            "set_sidebar" => {
                if let Some(shown) = body.get("shown").and_then(Value::as_bool) {
                    state.show_left_sidebar = shown;
                }
                if let Some(filter) = body.get("filter").and_then(Value::as_str) {
                    state.sidebar_filter = filter.to_owned();
                }
                if let Some(group) = body.get("grouping").and_then(Value::as_str) {
                    state.sidebar_grouping = match group {
                        "ByProject" => SidebarGrouping::ByProject,
                        "ByStatus" => SidebarGrouping::ByStatus,
                        "ByActivity" => SidebarGrouping::ByActivity,
                        "Flat" => SidebarGrouping::Flat,
                        _ => return Err(format!("invalid grouping: {group}")),
                    };
                }
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "set_explorer" => {
                if let Some(shown) = body.get("shown").and_then(Value::as_bool) {
                    state.show_right_explorer = shown;
                }
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "select_workspace" => {
                let id = body.get("id").and_then(Value::as_str).ok_or("missing id")?;
                state.select_workspace(id.to_owned());
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "select_agent" => {
                let id = body.get("id").and_then(Value::as_str).ok_or("missing id")?;
                state.select_agent(id.to_owned());
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "create_terminal" => {
                state.create_terminal_tab();
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "set_viewport" => {
                if let Some(arr) = body.get("size").and_then(Value::as_array)
                    && arr.len() == 2
                    && let (Some(w), Some(h)) = (arr[0].as_f64(), arr[1].as_f64())
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w as f32, h as f32)));
                }
                if let Some(max) = body.get("maximized").and_then(Value::as_bool) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(max));
                }
                if let Some(min) = body.get("minimized").and_then(Value::as_bool) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(min));
                }
                if let Some(zoom) = body.get("zoom").and_then(Value::as_f64) {
                    ctx.set_zoom_factor(zoom as f32);
                }
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "set_config" => {
                if let Some(v) = body.get("uiFontSize").and_then(Value::as_f64) {
                    state.config.ui_font_size = v as f32;
                }
                if let Some(v) = body.get("animateInterface").and_then(Value::as_bool) {
                    state.config.animate_interface = v;
                }
                if let Some(v) = body.get("soundEnabled").and_then(Value::as_bool) {
                    state.config.alerts.sound = v;
                }
                if let Some(v) = body.get("showFpsHud").and_then(Value::as_bool) {
                    state.config.show_fps_hud = v;
                    state.frame_stats.show_hud = v;
                }
                if let Some(v) = body.get("density").and_then(Value::as_str) {
                    if let Ok(d) = serde_json::from_value::<DensityPreset>(json!(v)) {
                        state.config.density = d;
                    }
                }
                if let Some(v) = body.get("sendBehavior").and_then(Value::as_str) {
                    if let Ok(sb) = serde_json::from_value::<SendBehavior>(json!(v)) {
                        state.config.send_behavior = sb;
                    }
                }
                state.config.save();
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "inject_drop_files" => {
                let paths: Vec<PathBuf> = body
                    .get("paths")
                    .and_then(Value::as_array)
                    .ok_or("missing paths")?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(PathBuf::from)
                    .collect();
                let pos = body.get("pos").and_then(Value::as_array).and_then(|a| {
                    if a.len() == 2 {
                        Some(egui::pos2(a[0].as_f64()? as f32, a[1].as_f64()? as f32))
                    } else {
                        None
                    }
                });
                state.positioned_file_drops.push(PositionedDrop { paths, pos });
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "inject_toast" => {
                let title = body.get("title").and_then(Value::as_str).unwrap_or("E2E notice");
                let detail = body.get("detail").and_then(Value::as_str);
                let mut toast = Toast::done(title);
                if let Some(d) = detail {
                    toast = toast.detail(d);
                }
                state.show_toast(toast);
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "inject_update_ready" => {
                let ver = body.get("version").and_then(Value::as_str).unwrap_or("9.9.9-e2e");
                state.update_ready = true;
                state.update_version = Some(ver.to_owned());
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "inject_log_finding" => {
                let msg = body.get("message").and_then(Value::as_str).unwrap_or("E2E simulated error in daemon log");
                let detail = body.get("detail").and_then(Value::as_str).unwrap_or("stack trace line 1");
                let severity = body.get("severity").and_then(Value::as_str).unwrap_or("Error");
                let finding_val = json!({
                    "component": Component::HexuPaseo,
                    "plugin": body.get("plugin").and_then(Value::as_str).unwrap_or(""),
                    "message": msg,
                    "detail": detail,
                    "count": 3,
                    "latest": state.frame_now_secs,
                    "warning": if severity.eq_ignore_ascii_case("warning") { 1 } else { 0 },
                    "error": if severity.eq_ignore_ascii_case("warning") { 0 } else { 1 },
                });
                if let Ok(finding) = serde_json::from_value::<Finding>(finding_val) {
                    let is_err = finding.severity() == Severity::Error;
                    state.bug_reports.log_health.snapshot.findings.push(finding);
                    if is_err {
                        state.bug_reports.log_health.snapshot.badge.errors += 1;
                    } else {
                        state.bug_reports.log_health.snapshot.badge.warnings += 1;
                    }
                    state.changes.everything();
                    Ok(json!({"ok": true}))
                } else {
                    Err("failed to construct finding".to_owned())
                }
            }
            "prefill_bug_report_from_finding" => {
                let idx = body.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                let finding = state
                    .bug_reports
                    .log_health
                    .snapshot
                    .findings
                    .get(idx)
                    .cloned()
                    .ok_or("finding index out of range")?;
                state.bug_reports.form = crate::bug_reports::Form::for_finding(&finding);
                if let Some(repo) = body.get("repository").and_then(Value::as_str) {
                    state.bug_reports.form.repository = repo.to_owned();
                }
                state.changes.everything();
                Ok(json!({
                    "ok": true,
                    "formOpen": state.bug_reports.form.open,
                    "repository": state.bug_reports.form.repository,
                    "textLen": state.bug_reports.form.text.len(),
                }))
            }
            "set_composer_text" => {
                let text = body.get("text").and_then(Value::as_str).unwrap_or("");
                state.composer_text = text.to_owned();
                state.focus_composer = true;
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "send_composer" => {
                state.send_composer_message();
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "cancel_agent" => {
                if let Some(id) = state.selected_agent_id.clone() {
                    state.send_cmd(crate::client::UiCommand::CancelAgent { agent_id: id });
                }
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "respond_permission" => {
                let agent_id = body
                    .get("agentId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| state.selected_agent_id.clone())
                    .ok_or("no selected agent")?;
                let req_id = body.get("requestId").and_then(Value::as_str).ok_or("missing requestId")?;
                let decision = body.get("decision").and_then(Value::as_str).unwrap_or("allow_once");
                let answer = match decision {
                    "allow_once" => crate::protocol::PermissionAnswer::Allow {
                        action_id: Some("allow_once".into()),
                        updated_input: None,
                    },
                    "allow_always" => crate::protocol::PermissionAnswer::Allow {
                        action_id: Some("allow_always".into()),
                        updated_input: None,
                    },
                    "deny" => crate::protocol::PermissionAnswer::Deny {
                        action_id: Some("deny".into()),
                        message: Some("Denied in E2E".into()),
                    },
                    other => return Err(format!("unknown decision: {other}")),
                };
                state.respond_permission(&agent_id, req_id, answer);
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "open_add_host" => {
                state.open_view(ActiveView::Settings);
                crate::ui::settings::open_add_host(ctx);
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "open_deep_link" => {
                let raw = body.get("url").and_then(Value::as_str).ok_or("missing url")?;
                let parsed = crate::deep_link::parse(raw).map_err(|e| e.to_string())?;
                state.handle_deep_link(parsed, ctx);
                state.changes.everything();
                Ok(json!({"ok": true}))
            }
            "close" => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                Ok(json!({"ok": true}))
            }
            other => Err(format!("unknown op: {other}")),
        }
    }
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub use imp::{Bridge, begin_frame, record_rect, record_segmented};
