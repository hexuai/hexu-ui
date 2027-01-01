use crate::theme::Palette;
use std::borrow::Cow;
use std::path::Path;

const PREFIX: &str = "```hexu-artifact\n";

#[derive(serde::Deserialize)]
pub(super) struct FileDeliveryCard<'a> {
    #[serde(borrow)]
    pub(super) path: Cow<'a, str>,
}

pub(super) fn parse(text: &str) -> Option<FileDeliveryCard<'_>> {
    let body = text
        .strip_prefix(PREFIX)?
        .trim_end()
        .strip_suffix("\n```")?;
    if body.len() > 4096 {
        return None;
    }
    let card: FileDeliveryCard<'_> = serde_json::from_str(body).ok()?;
    crate::client::valid_artifact_path(&card.path).then_some(card)
}

pub(super) fn show(
    ui: &mut egui::Ui,
    p: &Palette,
    card: &FileDeliveryCard<'_>,
    can_download: bool,
) -> bool {
    let name = Path::new(card.path.as_ref())
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(card.path.as_ref());
    let mut download = false;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(egui::RichText::new(name).strong());
        if name != card.path.as_ref() {
            ui.label(super::widgets::muted(p, card.path.as_ref()));
        }
        ui.horizontal(|ui| {
            if can_download {
                download = ui.button("Save to Downloads").clicked();
            }
            if ui.button("Copy path").clicked() {
                ui.ctx().copy_text(card.path.to_string());
            }
        });
    });
    download
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_artifacts_become_cards() {
        let artifact = "```hexu-artifact\n{\"path\":\"out/report.zip\"}\n```";
        assert_eq!(parse(artifact).unwrap().path, "out/report.zip");
        for text in [
            "[Report](file:///tmp/report.zip)",
            "```hexu-artifact\n{\"path\":\"../report.zip\"}\n```",
            "```hexu-artifact\n{\"path\":\"/tmp/report.zip\"}\n```",
            "```hexu-artifact\n{\"path\":\"a/../report.zip\"}\n```",
        ] {
            assert!(parse(text).is_none(), "{text}");
        }
    }
}
