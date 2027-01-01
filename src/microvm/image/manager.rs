use super::*;
use crate::microvm::run;
use std::path::Path;
use std::time::Duration;

const DOCKERFILE: &str = include_str!("../../../microvm/Dockerfile");
const DEADLINE: Duration = Duration::from_secs(240);

pub(crate) fn registry_reference(image: &str) -> bool {
    image
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && image
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"./:_-@".contains(&b))
        && ![".tar", ".tar.gz", ".tgz"]
            .iter()
            .any(|suffix| image.ends_with(suffix))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn prepare(_ctx: egui::Context, _source: Option<String>) -> Job<String> {
    unavailable()
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn prepare(ctx: egui::Context, source: Option<String>) -> Job<String> {
    if cfg!(test) {
        return Arc::new(OnceLock::from(Err(
            "MicroVM image changes are disabled in tests.".into(),
        )));
    }
    worker(ctx, move |executor| {
        let platform = match std::env::consts::ARCH {
            "x86_64" => "linux/amd64",
            "aarch64" => "linux/arm64",
            _ => return Err("The MicroVM image requires an amd64 or arm64 host.".into()),
        };
        let root = crate::session::state_dir().ok_or("No private state directory.")?;
        let dir = root
            .join("microvm")
            .join("images")
            .join(crate::browser::new_uuid_v4());
        let archive = dir.join("image.tar");
        let path = archive
            .to_str()
            .ok_or("The image archive path must be UTF-8.")?
            .to_owned();
        let result = executor.block_on(export(&dir, &archive, platform, source.as_deref()));
        if let Err(error) = result {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(error);
        }
        Ok(path)
    })
}

#[cfg(not(target_arch = "wasm32"))]
async fn export(
    dir: &Path,
    archive: &Path,
    platform: &str,
    source: Option<&str>,
) -> Result<(), String> {
    let docker = |args: &[&str]| {
        let mut command = run::command(Path::new("docker"));
        command.args(args).current_dir(dir);
        command
    };
    let context = dir.join("context");
    let _lock = crate::session::lock_private(dir, "image.lock").map_err(|e| e.to_string())?;
    let id = if let Some(image) = source {
        if !registry_reference(image) {
            return Err("Select a registry OCI image before pulling.".into());
        }
        run::output(
            docker(&["pull", "--platform", platform, "--", image]),
            DEADLINE,
        )
        .await
        .map_err(|_| "Docker could not pull the image. Check Docker and registry access.")?;
        run::output(
            docker(&["image", "inspect", "--format", "{{.Id}}", "--", image]),
            run::SETUP,
        )
        .await
        .map_err(|_| "Docker could not identify the pulled image.")?
    } else {
        // Keep the build context independent of the selected workspace.
        crate::session::write_private(&context, "Dockerfile", DOCKERFILE.as_bytes())
            .map_err(|e| e.to_string())?;
        run::output(docker(&["build", "--platform", platform, "--iidfile", "image-id", "context"]), DEADLINE)
            .await.map_err(|_| "Docker could not build the shipped MicroVM Dockerfile. Check Docker and registry access.")?;
        std::fs::read_to_string(dir.join("image-id"))
            .map_err(|_| "Docker did not report a built image ID.")?
    };
    let id = id.trim();
    if !id
        .strip_prefix("sha256:")
        .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("Docker did not return a valid image ID.".into());
    }
    // Existing machines keep their archive when settings switch to this one.
    run::output(
        docker(&["save", "--output", "image.tar", "--", id]),
        DEADLINE,
    )
    .await
    .map_err(|_| "Docker could not save the image archive.")?;
    if !archive.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Err("Docker did not write the image archive.".into());
    }
    Ok(())
}
