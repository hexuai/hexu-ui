//! Bind the trusted policy once. The decision still uses the current launch flags.
use hexu_plugin_api::{
    host::{Catalog, Context, Exports, Plugin},
    registry::{Deployment, Registry},
};
use hexu_update_api::{BACKGROUND_UPDATES, BackgroundUpdates};
use hexu_update_policy_plugin::UpdatePolicy;
use std::{io, sync::LazyLock};

struct Desktop;

impl Plugin for Desktop {
    fn id(&self) -> &'static str {
        "desktop"
    }

    fn mount(&self, context: Context<'_>) -> io::Result<Exports> {
        context.require(BACKGROUND_UPDATES)?;
        Ok(Exports::default())
    }
}

fn start(profile: Deployment) -> io::Result<Registry<Exports>> {
    let mut catalog = Catalog::default();
    catalog.register(UpdatePolicy)?;
    catalog.register(Desktop)?;
    catalog
        .start(profile)
        .map_err(|e| io::Error::other(format!("{e:?}")))
}

const PROFILE: &str = include_str!("update-plugins.json");

static HOST: LazyLock<Option<Registry<Exports>>> = LazyLock::new(|| {
    serde_json::from_str(PROFILE)
        .map_err(io::Error::from)
        .and_then(start)
        .map_err(|e| log::error!("Background updates disabled: {e}"))
        .ok()
});

// The registry is immutable for the process lifetime. No lookup or allocation per frame.
static POLICY: LazyLock<Option<&dyn BackgroundUpdates>> =
    LazyLock::new(|| HOST.as_ref()?.lookup("desktop", BACKGROUND_UPDATES));

pub(super) fn background_updates_enabled(bench_startup: bool, scripted: bool) -> bool {
    POLICY.is_some_and(|policy| policy.enabled(bench_startup, scripted))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hexu_plugin_api::lifecycle::Blocker;

    #[test]
    fn background_updates_require_a_live_policy() {
        let mut host = start(serde_json::from_str(PROFILE).unwrap()).unwrap();
        assert_eq!(host.blockers("policy"), [Blocker::RequiredBy("desktop")]);
        assert!(!host.unload("desktop"));
        assert!(!host.unload("policy"));
        let mut profile: Deployment = serde_json::from_str(PROFILE).unwrap();
        profile.instances.retain(|instance| instance.id != "policy");
        assert!(start(profile).is_err());
    }
}
