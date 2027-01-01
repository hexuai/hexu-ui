//! Right-click context menu for clickable links in Markdown and UI controls.

use crate::browser::{
    self, linked_file_if, open_external_file, open_external_url, open_file_in_built_in_browser,
    open_link_in_built_in_browser, safe_web_url,
};
use crate::clipboard::write_clipboard_text;
use crate::config::LinkOpenTarget;
use crate::icons::{FileIcon, Icon};
use crate::markdown::InlineSpan;
use crate::theme::Palette;
use crate::toast::Toast;
use crate::ui::widgets::{MenuRow, context_menu, menu_row, menu_separator, submenu_row};
use egui::{Id, Pos2, Response, Ui};
use std::path::{Path, PathBuf};

const LINK_MENU_MIN_WIDTH: f32 = 150.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkMenuKind {
    Web(String),
    Mailto(String),
    File {
        path: PathBuf,
        raw: String,
        is_html: bool,
    },
    CopyOnly(String),
}

impl LinkMenuKind {
    /// Classifies a link without performing filesystem I/O on the UI thread.
    pub(crate) fn classify(raw: &str, cwd: Option<&str>) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.chars().any(char::is_control) {
            return Some(Self::CopyOnly(trimmed.to_owned()));
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            return Some(match safe_web_url(trimmed) {
                Some(url) => Self::Web(url),
                None => Self::CopyOnly(trimmed.to_owned()),
            });
        }
        if lower.starts_with("mailto:") {
            return Some(Self::Mailto(trimmed.to_owned()));
        }
        if lower.starts_with("file://") {
            return Some(match linked_file_if(trimmed, cwd, |_| false) {
                Some(path) => Self::File {
                    is_html: is_html_path(&path),
                    path,
                    raw: trimmed.to_owned(),
                },
                None => Self::CopyOnly(trimmed.to_owned()),
            });
        }
        if trimmed.starts_with('#') {
            return Some(Self::CopyOnly(trimmed.to_owned()));
        }
        // "README.md" could be a host, but a link to a file beside it is likelier.
        let has_file_name = |path: &Path| {
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            !trimmed.contains('/') && FileIcon::for_name(name) != FileIcon::File
        };
        if let Some(path) = linked_file_if(trimmed, cwd, has_file_name) {
            return Some(Self::File {
                is_html: is_html_path(&path),
                path,
                raw: trimmed.to_owned(),
            });
        }
        if let Some(url) = safe_web_url(trimmed) {
            return Some(Self::Web(url));
        }
        Some(Self::CopyOnly(trimmed.to_owned()))
    }
}

fn is_html_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

/// Renders the link context menu rows for `raw` (relative to `cwd` for local paths).
pub(crate) fn show_link_menu_rows(ui: &mut Ui, p: &Palette, raw: &str, cwd: Option<&str>) {
    let Some(kind) = LinkMenuKind::classify(raw, cwd) else {
        return;
    };
    let copy_raw = raw.trim();
    match kind {
        LinkMenuKind::Web(url) => {
            let default_target = browser::link_open_target(ui.ctx());
            let row = |icon, target: LinkOpenTarget| MenuRow {
                icon: Some(icon),
                label: target.label(),
                detail: if target == default_target { "Default" } else { "" },
                detail_at_edge: true,
                ..Default::default()
            };
            submenu_row(ui, p, Icon::ExternalLink, "Open in", |ui| {
                if menu_row(ui, p, row(Icon::Globe, LinkOpenTarget::BuiltInBrowser)).clicked()
                    && let Err(err) = open_link_in_built_in_browser(ui.ctx(), &url)
                {
                    log::warn!("failed to open link in built-in browser {url}: {err}");
                    browser::request_toast(ui.ctx(), Toast::failed("Could not open the link").detail(err));
                }
                if menu_row(ui, p, row(Icon::ExternalLink, LinkOpenTarget::ExternalBrowser)).clicked()
                    && let Err(err) = open_external_url(&url)
                {
                    log::warn!("failed to open external link {url}: {err}");
                    browser::request_toast(ui.ctx(), Toast::failed("Could not open the link").detail(err));
                }
                menu_separator(ui, p);
                let settings = MenuRow {
                    icon: Some(Icon::Settings),
                    label: "Settings",
                    ..Default::default()
                };
                if menu_row(ui, p, settings).clicked() {
                    crate::ui::settings::request_open_links_settings(ui.ctx());
                }
            });
            let copy = MenuRow {
                icon: Some(Icon::Link),
                label: "Copy link",
                ..Default::default()
            };
            if menu_row(ui, p, copy).clicked() {
                write_clipboard_text(ui.ctx(), copy_raw);
                browser::request_toast(ui.ctx(), Toast::done("Copied link"));
            }
        }
        LinkMenuKind::Mailto(url) => {
            let open = MenuRow {
                icon: Some(Icon::ExternalLink),
                label: "Open externally",
                ..Default::default()
            };
            if menu_row(ui, p, open).clicked()
                && let Err(err) = open_external_url(&url)
            {
                log::warn!("failed to open mailto link {url}: {err}");
                browser::request_toast(ui.ctx(), Toast::failed("Could not open the link").detail(err));
            }
            let copy = MenuRow {
                icon: Some(Icon::Link),
                label: "Copy link",
                ..Default::default()
            };
            if menu_row(ui, p, copy).clicked() {
                write_clipboard_text(ui.ctx(), copy_raw);
                browser::request_toast(ui.ctx(), Toast::done("Copied link"));
            }
        }
        LinkMenuKind::File { path, raw, is_html } => {
            if is_html {
                submenu_row(ui, p, Icon::ExternalLink, "Open in", |ui| {
                    let built_in = MenuRow {
                        icon: Some(Icon::Globe),
                        label: "Built-in browser",
                        ..Default::default()
                    };
                    if menu_row(ui, p, built_in).clicked()
                        && let Err(err) = open_file_in_built_in_browser(ui.ctx(), &path)
                    {
                        log::warn!("failed to open file in built-in browser {}: {err}", path.display());
                        browser::request_toast(ui.ctx(), Toast::failed("Could not open the file").detail(err));
                    }
                    let external = MenuRow {
                        icon: Some(Icon::ExternalLink),
                        label: "External browser",
                        ..Default::default()
                    };
                    if menu_row(ui, p, external).clicked()
                        && let Err(err) = open_external_file(&path)
                    {
                        log::warn!("failed to open file externally {}: {err}", path.display());
                        browser::request_toast(ui.ctx(), Toast::failed("Could not open the file").detail(err));
                    }
                    let preview = MenuRow {
                        icon: Some(Icon::Eye),
                        label: "Preview",
                        ..Default::default()
                    };
                    if menu_row(ui, p, preview).clicked() {
                        crate::markdown::request_file_preview(ui.ctx(), path.clone());
                    }
                    if let Some(parent) = path.parent() {
                        menu_separator(ui, p);
                        let folder = MenuRow {
                            icon: Some(Icon::FolderOpen),
                            label: "Folder",
                            ..Default::default()
                        };
                        if menu_row(ui, p, folder).clicked()
                            && let Err(err) = open_external_file(parent)
                        {
                            log::warn!("failed to open folder {}: {err}", parent.display());
                            browser::request_toast(ui.ctx(), Toast::failed("Could not open the folder").detail(err));
                        }
                    }
                });
            } else {
                let preview = MenuRow {
                    icon: Some(Icon::Eye),
                    label: "Open preview",
                    ..Default::default()
                };
                if menu_row(ui, p, preview).clicked() {
                    crate::markdown::request_file_preview(ui.ctx(), path.clone());
                }
                let external = MenuRow {
                    icon: Some(Icon::ExternalLink),
                    label: "Open externally",
                    ..Default::default()
                };
                if menu_row(ui, p, external).clicked()
                    && let Err(err) = open_external_file(&path)
                {
                    log::warn!("failed to open file externally {}: {err}", path.display());
                    browser::request_toast(ui.ctx(), Toast::failed("Could not open the file").detail(err));
                }
                if let Some(parent) = path.parent() {
                    let folder = MenuRow {
                        icon: Some(Icon::FolderOpen),
                        label: "Open folder",
                        ..Default::default()
                    };
                    if menu_row(ui, p, folder).clicked()
                        && let Err(err) = open_external_file(parent)
                    {
                        log::warn!("failed to open folder {}: {err}", parent.display());
                        browser::request_toast(ui.ctx(), Toast::failed("Could not open the folder").detail(err));
                    }
                }
            }
            menu_separator(ui, p);
            let path_text = path.to_string_lossy().into_owned();
            let copy_path = MenuRow {
                icon: Some(Icon::Copy),
                label: "Copy path",
                ..Default::default()
            };
            if menu_row(ui, p, copy_path).clicked() {
                write_clipboard_text(ui.ctx(), &path_text);
                browser::request_toast(ui.ctx(), Toast::done("Copied path"));
            }
            if raw != path_text {
                let copy_link = MenuRow {
                    icon: Some(Icon::Link),
                    label: "Copy link",
                    ..Default::default()
                };
                if menu_row(ui, p, copy_link).clicked() {
                    write_clipboard_text(ui.ctx(), &raw);
                    browser::request_toast(ui.ctx(), Toast::done("Copied link"));
                }
            }
        }
        LinkMenuKind::CopyOnly(raw) => {
            let copy = MenuRow {
                icon: Some(Icon::Link),
                label: "Copy link",
                ..Default::default()
            };
            if menu_row(ui, p, copy).clicked() {
                write_clipboard_text(ui.ctx(), &raw);
                browser::request_toast(ui.ctx(), Toast::done("Copied link"));
            }
        }
    }
}

/// Attaches the standard link right-click context menu to a standalone clickable link widget.
pub(crate) fn show_link_context_menu(resp: &Response, p: &Palette, url: &str, cwd: Option<&str>) {
    if url.trim().is_empty() {
        return;
    }
    context_menu(resp, |ui| show_link_menu_rows(ui, p, url, cwd));
}

#[derive(Clone, Copy)]
struct ActiveInlineLinkMenu {
    label_id: Id,
    span_idx: usize,
    popup_id: Id,
    anchor: Pos2,
}

fn active_inline_menu_id() -> Id {
    Id::unique("hexu_ui_active_inline_link_menu")
}

/// Manages the right-click context menu for inline Markdown links inside a shared `Label`.
///
/// Returns `true` when this label's link menu was open at the start of the frame or opened now,
/// so the caller suppresses hover tooltips and link clicks while dismissing the menu.
pub(crate) fn show_inline_link_context_menu(
    ui: &Ui,
    resp: &Response,
    p: &Palette,
    spans: &[InlineSpan],
    target: Option<(usize, &str)>,
    cwd: Option<&str>,
) -> bool {
    let ctx = ui.ctx();
    let secondary_clicked = resp.secondary_clicked();
    if !secondary_clicked && !egui::Popup::is_any_open(ctx) {
        return false;
    }

    let active = ctx.data(|d| d.get_temp::<ActiveInlineLinkMenu>(active_inline_menu_id()));
    let was_open_here = active.is_some_and(|a| a.label_id == resp.id && egui::Popup::is_id_open(ctx, a.popup_id));

    if secondary_clicked {
        let Some((span_idx, url)) = target else {
            if let Some(prev) = active
                && prev.label_id == resp.id
            {
                egui::Popup::close_id(ctx, prev.popup_id);
                ctx.data_mut(|d| d.remove::<ActiveInlineLinkMenu>(active_inline_menu_id()));
            }
            return was_open_here;
        };
        if url.trim().is_empty() {
            return was_open_here;
        }
        let popup_id = resp.id.with(("link_ctx", span_idx));
        let anchor = resp
            .interact_pointer_pos()
            .or_else(|| resp.hover_pos())
            .unwrap_or_else(|| resp.rect.center());
        if let Some(prev) = active
            && prev.popup_id != popup_id
        {
            egui::Popup::close_id(ctx, prev.popup_id);
        }
        let next = ActiveInlineLinkMenu {
            label_id: resp.id,
            span_idx,
            popup_id,
            anchor,
        };
        ctx.data_mut(|d| d.insert_temp(active_inline_menu_id(), next));
        egui::Popup::menu(resp)
            .id(popup_id)
            .open_memory(Some(egui::SetOpenCommand::Bool(true)))
            .at_position(anchor)
            .show(|ui| {
                ui.set_min_width(LINK_MENU_MIN_WIDTH);
                ui.spacing_mut().item_spacing.y = 0.0;
                show_link_menu_rows(ui, p, url, cwd);
            });
        return true;
    }

    let Some(active) = active.filter(|a| a.label_id == resp.id) else {
        return false;
    };
    if !was_open_here {
        ctx.data_mut(|d| d.remove::<ActiveInlineLinkMenu>(active_inline_menu_id()));
        return false;
    }
    let Some(InlineSpan::Link { url, .. }) = spans.get(active.span_idx) else {
        egui::Popup::close_id(ctx, active.popup_id);
        ctx.data_mut(|d| d.remove::<ActiveInlineLinkMenu>(active_inline_menu_id()));
        return true;
    };

    egui::Popup::menu(resp)
        .id(active.popup_id)
        .open_memory(if resp.clicked() {
            Some(egui::SetOpenCommand::Bool(false))
        } else {
            None
        })
        .at_position(active.anchor)
        .show(|ui| {
            ui.set_min_width(LINK_MENU_MIN_WIDTH);
            ui.spacing_mut().item_spacing.y = 0.0;
            show_link_menu_rows(ui, p, url, cwd);
        });
    if !egui::Popup::is_id_open(ctx, active.popup_id) {
        ctx.data_mut(|d| d.remove::<ActiveInlineLinkMenu>(active_inline_menu_id()));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::{CachedMarkdown, MdStyle};
    use crate::theme::ThemeKind;
    use egui::{Event, Modifiers, OutputCommand, PointerButton, Rect, Vec2};

    fn run_frame(
        ctx: &egui::Context,
        time: &mut f64,
        events: Vec<Event>,
        mut body: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        *time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 640.0))),
            time: Some(*time),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                body(ui);
            });
        });
        out.textures_delta.clear();
        out
    }

    fn pointer_click(
        ctx: &egui::Context,
        time: &mut f64,
        pos: Pos2,
        button: PointerButton,
        mut body: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        run_frame(ctx, time, vec![Event::PointerMoved(pos)], &mut body);
        run_frame(
            ctx,
            time,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            &mut body,
        );
        run_frame(
            ctx,
            time,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            &mut body,
        );
        // Settle frame so newly opened popups finish their sizing pass.
        run_frame(ctx, time, vec![Event::PointerMoved(pos)], &mut body)
    }

    fn hover_settle(
        ctx: &egui::Context,
        time: &mut f64,
        pos: Pos2,
        mut body: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        run_frame(ctx, time, vec![Event::PointerMoved(pos)], &mut body);
        run_frame(ctx, time, vec![Event::PointerMoved(pos)], &mut body)
    }

    /// Clicks and returns the release frame's `FullOutput` (which carries `OutputCommand::CopyText`).
    fn primary_click_output(
        ctx: &egui::Context,
        time: &mut f64,
        pos: Pos2,
        mut body: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        run_frame(ctx, time, vec![Event::PointerMoved(pos)], &mut body);
        run_frame(
            ctx,
            time,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            &mut body,
        );
        run_frame(
            ctx,
            time,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            &mut body,
        )
    }

    fn find_painted_text(out: &egui::FullOutput, needle: &str) -> Option<Pos2> {
        for clipped in &out.shapes {
            if let Some(pos) = find_text_in_shape(&clipped.shape, needle) {
                return Some(pos);
            }
        }
        None
    }

    fn find_text_in_shape(shape: &egui::Shape, needle: &str) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == needle => {
                Some(text.visual_bounding_rect().center())
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find_text_in_shape(s, needle)),
            _ => None,
        }
    }

    fn find_text_containing(out: &egui::FullOutput, needle: &str) -> Option<Pos2> {
        fn in_shape(shape: &egui::Shape, needle: &str) -> Option<Pos2> {
            match shape {
                egui::Shape::Text(text) => {
                    let full = text.galley.text();
                    let byte_idx = full.find(needle)?;
                    let char_idx = full[..byte_idx].chars().count();
                    let mut seen = 0;
                    for row in &text.galley.rows {
                        if char_idx < seen + row.glyphs.len() {
                            let col = char_idx - seen;
                            let glyph = row.glyphs.get(col)?;
                            let local = Pos2::new(
                                row.pos.x + glyph.pos.x + glyph.advance_width * 0.5,
                                row.pos.y + row.size.y * 0.5,
                            );
                            return Some(text.pos + local.to_vec2());
                        }
                        seen += row.glyphs.len() + usize::from(row.ends_with_newline);
                    }
                    None
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| in_shape(s, needle)),
                _ => None,
            }
        }
        out.shapes.iter().find_map(|c| in_shape(&c.shape, needle))
    }

    fn copied_texts(out: &egui::FullOutput) -> Vec<String> {
        out.platform_output
            .commands
            .iter()
            .filter_map(|cmd| match cmd {
                OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn classifies_web_mailto_file_and_unsafe_links_without_filesystem_io() {
        assert_eq!(
            LinkMenuKind::classify("https://maci0.github.io/docs/", None),
            Some(LinkMenuKind::Web("https://maci0.github.io/docs/".into())),
        );
        assert_eq!(
            LinkMenuKind::classify("http://localhost:3000/app", None),
            Some(LinkMenuKind::Web("http://localhost:3000/app".into())),
        );
        assert_eq!(
            LinkMenuKind::classify("example.com/docs", None),
            Some(LinkMenuKind::Web("https://example.com/docs".into())),
        );
        assert_eq!(
            LinkMenuKind::classify("mailto:dev@example.com", None),
            Some(LinkMenuKind::Mailto("mailto:dev@example.com".into())),
        );
        assert_eq!(
            LinkMenuKind::classify("docs/index.html", Some("/repo")),
            Some(LinkMenuKind::File {
                path: PathBuf::from("/repo/docs/index.html"),
                raw: "docs/index.html".into(),
                is_html: true,
            }),
        );
        assert_eq!(
            LinkMenuKind::classify("scripts/bench.py#L12", Some("/repo")),
            Some(LinkMenuKind::File {
                path: PathBuf::from("/repo/scripts/bench.py"),
                raw: "scripts/bench.py#L12".into(),
                is_html: false,
            }),
        );
        for (link, path) in [
            ("docs", "/repo/docs"),
            ("Makefile", "/repo/Makefile"),
            ("README.md", "/repo/README.md"),
            ("README.md#L12", "/repo/README.md"),
            ("limits.ts:12:3", "/repo/limits.ts"),
        ] {
            assert_eq!(
                LinkMenuKind::classify(link, Some("/repo")),
                Some(LinkMenuKind::File { path: path.into(), raw: link.into(), is_html: false }),
            );
        }
        for host in ["example.com", "localhost", "localhost:3000", "example.com/a.md"] {
            let kind = LinkMenuKind::classify(host, Some("/repo"));
            assert!(matches!(kind, Some(LinkMenuKind::Web(_))), "{host}: {kind:?}");
        }
        assert_eq!(
            LinkMenuKind::classify("file:///tmp/report.html", None),
            Some(LinkMenuKind::File {
                path: PathBuf::from("/tmp/report.html"),
                raw: "file:///tmp/report.html".into(),
                is_html: true,
            }),
        );
        for unsafe_or_anchor in [
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "custom://evil.example/path",
            "https://example.com/a\nb",
            "#section-1",
        ] {
            assert_eq!(
                LinkMenuKind::classify(unsafe_or_anchor, Some("/repo")),
                Some(LinkMenuKind::CopyOnly(unsafe_or_anchor.into())),
                "must never offer open actions for {unsafe_or_anchor}",
            );
        }
        assert_eq!(LinkMenuKind::classify("   ", None), None);
    }

    #[test]
    fn markdown_link_context_menu_actions_and_default_labels() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };
        let mut md = CachedMarkdown::from_text(
            "Visit [Paseo Docs](https://paseo.sh/docs) for details.".into(),
        );
        let mut time = 0.0;

        let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
        let link_pos =
            find_text_containing(&out, "Paseo Docs").expect("markdown link should be painted");

        // 1. Right-click opens menu with Open in and Copy link; default is External browser.
        let out = pointer_click(&ctx, &mut time, link_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        let open_in_pos = find_painted_text(&out, "Open in").expect("Open in row should show");
        let copy_pos = find_painted_text(&out, "Copy link").expect("Copy link row should show");

        // Hover Open in to show submenu with External browser as the default.
        let out = hover_settle(&ctx, &mut time, open_in_pos, |ui| {
            md.render(ui, &p, style, None);
        });
        assert!(find_painted_text(&out, "Built-in browser").is_some());
        let default = find_painted_text(&out, "Default").expect("one browser is the default");
        let external = find_painted_text(&out, "External browser").expect("External browser row");
        assert!((default.y - external.y).abs() < 3.0, "{default:?} {external:?}");
        assert!(find_painted_text(&out, "Settings").is_some());

        // Click Copy link -> emits clipboard command + toast and closes popup.
        run_frame(&ctx, &mut time, vec![Event::PointerMoved(copy_pos)], |ui| {
            md.render(ui, &p, style, None);
        });
        run_frame(
            &ctx,
            &mut time,
            vec![
                Event::PointerMoved(copy_pos),
                Event::PointerButton {
                    pos: copy_pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            |ui| md.render(ui, &p, style, None),
        );
        let out = run_frame(
            &ctx,
            &mut time,
            vec![
                Event::PointerMoved(copy_pos),
                Event::PointerButton {
                    pos: copy_pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
            |ui| md.render(ui, &p, style, None),
        );
        assert_eq!(copied_texts(&out), vec!["https://paseo.sh/docs".to_owned()]);
        assert_eq!(browser::take_pending_toast(&ctx).map(|toast| toast.text()).as_deref(), Some("Copied link"));
        assert!(!egui::Popup::is_any_open(&ctx));

        // 2. Switch default target to Built-in browser and verify that the note moves.
        browser::set_link_open_target(&ctx, LinkOpenTarget::BuiltInBrowser);
        let out = pointer_click(&ctx, &mut time, link_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        let open_in_pos = find_painted_text(&out, "Open in").expect("Open in row");
        let out = hover_settle(&ctx, &mut time, open_in_pos, |ui| {
            md.render(ui, &p, style, None);
        });
        let built_in_pos = find_painted_text(&out, "Built-in browser").expect("Built-in browser row");
        let default = find_painted_text(&out, "Default").expect("one browser is the default");
        assert!((default.y - built_in_pos.y).abs() < 3.0, "{default:?} {built_in_pos:?}");
        assert!(find_painted_text(&out, "External browser").is_some());

        // Click Built-in browser -> queues URL for embedded browser.
        pointer_click(&ctx, &mut time, built_in_pos, PointerButton::Primary, |ui| {
            md.render(ui, &p, style, None);
        });
        assert_eq!(
            browser::take_pending_open_in_paseo_browser(&ctx).as_deref(),
            Some("https://paseo.sh/docs"),
        );

        // 3. Open in -> External browser calls scheme-checked external opener.
        let _ = browser::take_test_opened_external();
        let out = pointer_click(&ctx, &mut time, link_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        let open_in_pos = find_painted_text(&out, "Open in").expect("Open in row");
        let out = hover_settle(&ctx, &mut time, open_in_pos, |ui| {
            md.render(ui, &p, style, None);
        });
        let external_pos =
            find_painted_text(&out, "External browser").expect("External browser row");
        pointer_click(&ctx, &mut time, external_pos, PointerButton::Primary, |ui| {
            md.render(ui, &p, style, None);
        });
        assert_eq!(
            browser::take_test_opened_external(),
            vec!["https://paseo.sh/docs".to_owned()],
        );

        // 4. Open in -> Settings requests Settings focused on Links.
        let out = pointer_click(&ctx, &mut time, link_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        let open_in_pos = find_painted_text(&out, "Open in").expect("Open in row");
        let out = hover_settle(&ctx, &mut time, open_in_pos, |ui| {
            md.render(ui, &p, style, None);
        });
        let settings_pos = find_painted_text(&out, "Settings").expect("Settings row");
        pointer_click(&ctx, &mut time, settings_pos, PointerButton::Primary, |ui| {
            md.render(ui, &p, style, None);
        });
        assert!(crate::ui::settings::take_open_links_settings(&ctx));
    }

    #[test]
    fn right_clicking_non_link_text_in_markdown_does_not_open_link_menu() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };
        let mut md = CachedMarkdown::from_text(
            "Plain words before [Paseo](https://paseo.sh) link.".into(),
        );
        let mut time = 0.0;

        let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
        let plain_pos = find_text_containing(&out, "Plain").expect("plain text painted");
        let out = pointer_click(&ctx, &mut time, plain_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        assert!(find_painted_text(&out, "Open in").is_none());
        assert!(find_painted_text(&out, "Copy link").is_none());
        // Non-link markdown text opens the selection context menu instead of the link menu.
        assert!(find_painted_text(&out, "Copy").is_some());
        assert!(find_painted_text(&out, "Select All").is_some());
    }

    #[test]
    fn unsafe_scheme_markdown_link_only_offers_copy_link() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };
        let mut md = CachedMarkdown::from_text("Click [Danger](javascript:alert(1)) now.".into());
        let mut time = 0.0;

        let out = run_frame(&ctx, &mut time, vec![], |ui| md.render(ui, &p, style, None));
        let link_pos = find_text_containing(&out, "Danger").expect("link painted");
        let out = pointer_click(&ctx, &mut time, link_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, None);
        });
        assert!(find_painted_text(&out, "Open in").is_none());
        assert!(find_painted_text(&out, "Built-in browser").is_none());
        assert!(find_painted_text(&out, "External browser").is_none());
        let copy_pos = find_painted_text(&out, "Copy link").expect("Copy link row");
        let out = primary_click_output(&ctx, &mut time, copy_pos, |ui| {
            md.render(ui, &p, style, None);
        });
        assert_eq!(copied_texts(&out), vec!["javascript:alert(1)".to_owned()]);
    }

    #[test]
    fn file_link_context_menu_offers_file_actions_and_copy_path() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let style = MdStyle {
            font_size: 14.0,
            code_font_size: 12.0,
            muted: false,
        };
        let mut md =
            CachedMarkdown::from_text("See [Bench](scripts/bench.py) and [Site](docs/index.html).".into());
        let mut time = 0.0;

        let out = run_frame(&ctx, &mut time, vec![], |ui| {
            md.render(ui, &p, style, Some("/repo"));
        });
        let script_pos = find_text_containing(&out, "Bench").expect("script link painted");
        let out = pointer_click(&ctx, &mut time, script_pos, PointerButton::Secondary, |ui| {
            md.render(ui, &p, style, Some("/repo"));
        });
        assert!(find_painted_text(&out, "Open preview").is_some());
        assert!(find_painted_text(&out, "Open externally").is_some());
        assert!(find_painted_text(&out, "Open folder").is_some());
        let copy_path_pos = find_painted_text(&out, "Copy path").expect("Copy path row");
        assert!(find_painted_text(&out, "Copy link").is_some());

        let out = primary_click_output(&ctx, &mut time, copy_path_pos, |ui| {
            md.render(ui, &p, style, Some("/repo"));
        });
        assert_eq!(copied_texts(&out), vec!["/repo/scripts/bench.py".to_owned()]);
        assert_eq!(browser::take_pending_toast(&ctx).map(|toast| toast.text()).as_deref(), Some("Copied path"));
    }

    #[test]
    fn standalone_link_widget_context_menu_copies_link() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut time = 0.0;
        let link_rect = std::cell::Cell::new(Rect::NOTHING);

        let render = |ui: &mut Ui| {
            let resp = ui.link("Benchmark");
            link_rect.set(resp.rect);
            show_link_context_menu(&resp, &p, "https://example.com/bench", None);
        };

        run_frame(&ctx, &mut time, vec![], render);
        let out = pointer_click(
            &ctx,
            &mut time,
            link_rect.get().center(),
            PointerButton::Secondary,
            render,
        );
        assert!(find_painted_text(&out, "Open in").is_some());
        let copy_pos = find_painted_text(&out, "Copy link").expect("Copy link row");
        let out = primary_click_output(&ctx, &mut time, copy_pos, render);
        assert_eq!(copied_texts(&out), vec!["https://example.com/bench".to_owned()]);
    }
}
