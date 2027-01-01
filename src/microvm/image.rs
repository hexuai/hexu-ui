mod manager;
pub(crate) use manager::{prepare, registry_reference};
#[cfg(not(target_arch = "wasm32"))]
use super::{Job, worker};
#[cfg(target_arch = "wasm32")]
use super::{Job, unavailable};
use serde::{Deserialize, Deserializer};
use std::io::Read as _;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub const DEFAULT_IMAGE_VERSION: &str = "2.7.0";
pub const DEFAULT_IMAGE: &str = "ghcr.io/anomalyco/opencode:2.7.0@sha256:eec89022e4457f0d8039f279ac30a12724c705a78f5d24ed57cbca2db0d7739c";

pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let image = String::deserialize(deserializer)?;
    Ok(if image.trim().is_empty() {
        DEFAULT_IMAGE.into()
    } else {
        image
    })
}

#[cfg(target_arch = "wasm32")]
pub fn check_image_release(_ctx: egui::Context) -> Job<Option<semver::Version>> {
    Arc::new(OnceLock::from(Err(
        "MicroVM image checks are unavailable in the browser.".into(),
    )))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn check_image_release(ctx: egui::Context) -> Job<Option<semver::Version>> {
    if cfg!(test) {
        return Arc::new(OnceLock::from(Err(
            "Release checks are disabled in tests.".into()
        )));
    }
    worker(ctx, |_| {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(10)))
            .build();
        let response = ureq::Agent::new_with_config(config)
            .get("https://api.github.com/repos/anomalyco/opencode/releases/latest")
            .header("User-Agent", "hexu")
            .call()
            .map_err(|error| error.to_string())?;
        let mut json = String::new();
        response
            .into_body()
            .into_with_config()
            .limit(256 * 1024)
            .reader()
            .read_to_string(&mut json)
            .map_err(|error| error.to_string())?;
        newer_release(&json)
    })
}

fn newer_release(json: &str) -> Result<Option<semver::Version>, String> {
    let release: Release = serde_json::from_str(json).map_err(|error| error.to_string())?;
    let version = release
        .tag_name
        .trim_start_matches('v')
        .parse::<semver::Version>()
        .map_err(|error| error.to_string())?;
    let pinned =
        semver::Version::parse(DEFAULT_IMAGE_VERSION).expect("valid bundled OpenCode version");
    Ok((version.pre.is_empty() && version > pinned).then_some(version))
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_code_release_check_offers_only_a_newer_stable_version() {
        let pinned = semver::Version::parse(DEFAULT_IMAGE_VERSION).unwrap();
        let next = format!("{}.{}.0", pinned.major, pinned.minor + 1);
        let release = |tag: &str| newer_release(&serde_json::json!({"tag_name": tag}).to_string());
        assert_eq!(
            release(&format!("v{next}")).unwrap().unwrap().to_string(),
            next
        );
        assert_eq!(release(&format!("v{next}-rc.1")).unwrap(), None);
        assert_eq!(release(&format!("v{pinned}")).unwrap(), None);
        assert_eq!(release("v0.1.0").unwrap(), None);
        assert!(release("invalid").is_err());
    }
}
