//! Export conversation messages using the same history pages as the conversation view.

use crate::state::{AppState, ConnectionState, TimelineRowKind};
use crate::toast::Toast;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const SUPPORTED: bool = cfg!(all(
    not(target_os = "ios"),
    not(target_os = "android")
));

pub(crate) struct PendingExport {
    agent_id: String,
    started: crate::time::Instant,
}

struct Message {
    role: &'static str,
    text: String,
    images: usize,
}

pub(crate) fn start(state: &mut AppState, ctx: &egui::Context, agent_id: String) {
    if state.transcript_export.is_some() {
        state.show_toast(Toast::note("A transcript is already loading"));
        return;
    }
    if matches!(state.connection, ConnectionState::Connected(_))
        && state
            .timelines
            .get(&agent_id)
            .is_some_and(|tl| tl.error.is_some())
    {
        state.fetch_timeline(&agent_id);
    }
    state.transcript_export = Some(PendingExport {
        agent_id,
        started: crate::time::Instant::now(),
    });
    advance(state, ctx);
}

pub(crate) fn advance(state: &mut AppState, ctx: &egui::Context) {
    let Some(request) = state.transcript_export.as_ref() else {
        return;
    };
    let id = request.agent_id.as_str();
    let timeline = state.timelines.get(id);
    let failure = timeline.and_then(|tl| tl.error.as_deref()).or_else(|| {
        (request.started.elapsed() >= Duration::from_secs(60))
            .then_some("History loading timed out")
    });
    if let Some(error) = failure {
        let toast = Toast::failed("Transcript export failed").detail(error);
        state.transcript_export = None;
        state.show_toast(toast);
        return;
    }
    if let Some(tl) = timeline
        && tl.loaded
        && !tl.is_fetching()
        && !tl.is_fetching_older()
        && tl.older_than().is_none()
    {
        let messages: Vec<_> = tl
            .rows
            .iter()
            .filter_map(|row| match &row.kind {
                TimelineRowKind::User {
                    text,
                    images,
                    sent: None,
                } => Some(Message {
                    role: "User",
                    text: text.clone(),
                    images: images.len(),
                }),
                TimelineRowKind::Assistant { md, .. } => Some(Message {
                    role: "Assistant",
                    text: md.source.clone(),
                    images: 0,
                }),
                _ => None,
            })
            .collect();
        state.transcript_export = None;
        if messages.is_empty() {
            state.show_toast(Toast::note("There are no messages to export"));
        } else {
            save_in_background(ctx, messages);
        }
        return;
    }
    if !matches!(state.connection, ConnectionState::Connected(_)) {
        state.transcript_export = None;
        state.show_toast(Toast::warning(
            "Connect to load the rest of this transcript",
        ));
        return;
    }

    let fetch_tail = timeline.is_none_or(|tl| !tl.loaded && !tl.is_fetching());
    let fetch_older =
        timeline.is_some_and(|tl| tl.loaded && !tl.is_fetching() && !tl.is_fetching_older());
    if fetch_tail || fetch_older {
        let id = id.to_owned();
        if fetch_tail {
            state.fetch_timeline(&id);
        } else {
            state.fetch_older(&id);
        }
    }
    ctx.request_repaint_after(Duration::from_millis(250));
}

#[cfg(target_arch = "wasm32")]
fn save_in_background(ctx: &egui::Context, messages: Vec<Message>) {
    let mut bytes = Vec::new();
    let toast = match write_markdown(&mut bytes, &messages) {
        Ok(()) => {
            let filename = format!("hexu-transcript-{}.md", crate::browser::new_uuid_v4());
            match crate::web::browser_api::download_bytes(
                &filename,
                "text/markdown;charset=utf-8",
                &bytes,
            ) {
                Ok(()) => Toast::done("Transcript exported").detail(filename),
                Err(error) => Toast::failed("Transcript export failed").detail(error),
            }
        }
        Err(error) => Toast::failed("Transcript export failed").detail(error),
    };
    crate::browser::request_toast(ctx, toast);
}

#[cfg(not(target_arch = "wasm32"))]
fn save_in_background(ctx: &egui::Context, messages: Vec<Message>) {
    let worker_ctx = ctx.clone();
    let worker = std::thread::Builder::new()
        .name("transcript export".into())
        .spawn(move || {
            let toast = match save_to_downloads(&messages) {
                Ok(path) => Toast::done("Transcript exported").detail(path.display()),
                Err(error) => Toast::failed("Transcript export failed").detail(error),
            };
            crate::browser::request_toast(&worker_ctx, toast);
        });
    if let Err(error) = worker {
        crate::browser::request_toast(ctx, Toast::failed("Transcript export failed").detail(error));
    }
}

fn save_to_downloads(messages: &[Message]) -> io::Result<PathBuf> {
    let home =
        std::env::home_dir().ok_or_else(|| io::Error::other("Home directory unavailable"))?;
    let directory = home.join("Downloads");
    std::fs::create_dir_all(&directory)?;
    let path = directory.join(format!(
        "hexu-transcript-{}.md",
        crate::browser::new_uuid_v4()
    ));
    write_atomic(&path, messages)?;
    Ok(path)
}

fn write_atomic(path: &Path, messages: &[Message]) -> io::Result<()> {
    let temporary = path.with_extension("md.part");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let result = (|| {
        {
            let mut writer = io::BufWriter::new(&mut file);
            write_markdown(&mut writer, messages)?;
            writer.flush()?;
        }
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

fn write_markdown(mut out: impl Write, messages: &[Message]) -> io::Result<()> {
    writeln!(out, "# Conversation transcript")?;
    for message in messages {
        writeln!(out, "\n## {}", message.role)?;
        let text = message.text.replace("\r\n", "\n").replace('\r', "\n");
        if !text.trim().is_empty() {
            writeln!(out, "\n{}", text.trim_end_matches('\n'))?;
        }
        match message.images {
            0 => {}
            1 => writeln!(out, "\n_1 image attached_")?,
            count => writeln!(out, "\n_{count} images attached_")?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_preserves_code_and_formats_attachment_only_messages() {
        let messages = [
            Message {
                role: "User",
                text: "你好\r\n\r\n    indented\r\n".into(),
                images: 0,
            },
            Message {
                role: "Assistant",
                text: "```rust\nfn main() {}\n```\n\n".into(),
                images: 0,
            },
            Message {
                role: "User",
                text: String::new(),
                images: 2,
            },
        ];
        let mut bytes = Vec::new();
        write_markdown(&mut bytes, &messages).unwrap();
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            "# Conversation transcript\n\n## User\n\n你好\n\n    indented\n\n## Assistant\n\n```rust\nfn main() {}\n```\n\n## User\n\n_2 images attached_\n",
        );
    }

    #[test]
    fn export_publishes_the_markdown_and_cleans_up_after_rename_failure() {
        let dir = std::env::temp_dir().join(crate::browser::new_uuid_v4());
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("conversation.md");
        write_atomic(&path, &[]).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# Conversation transcript\n"
        );
        assert!(!path.with_extension("md.part").exists());
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(write_atomic(&path, &[]).is_err());
        assert!(!path.with_extension("md.part").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
