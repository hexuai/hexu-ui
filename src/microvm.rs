//! Local agent jobs. No daemon request can express a required VM boundary.

mod image;
pub mod install;
mod probe;
pub use image::{DEFAULT_IMAGE, DEFAULT_IMAGE_VERSION, check_image_release};
pub(crate) use image::{prepare as prepare_image, registry_reference};
pub use probe::{Check, CheckStatus, Setup};
#[cfg(test)]
pub(crate) use probe::test_setup;
mod run;
pub(crate) use run::{guest_command, validate_prompt};
pub mod smol;
pub(crate) mod task;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub enabled: bool,
    pub persistent: bool,
    pub limits: smol::Limits,
    pub writable: bool,
    pub offline: bool,
    pub harness: String,
    #[serde(deserialize_with = "image::deserialize")]
    pub image: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            persistent: false,
            limits: smol::Limits::default(),
            writable: false,
            offline: false,
            harness: r#"["opencode","run","--"]"#.into(),
            image: DEFAULT_IMAGE.into(),
        }
    }
}

impl Settings {
    pub fn reset_image(&mut self) {
        self.image = DEFAULT_IMAGE.into();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runtime {
    program: PathBuf,
    pub smol: smol::Support,
}

impl Runtime {
    #[cfg(test)]
    pub fn fixture() -> Self {
        Self { program: PathBuf::new(), smol: smol::Support { allow: true, sessions: true, ram: true } }
    }

    pub fn policy(&self, settings: &Settings) -> Result<(), &'static str> {
        if !settings.limits.valid() {
            return Err("Invalid smolvm resource limits.");
        }
        if !settings.offline && !self.smol.allow {
            return Err("Update smolvm for --block-private or choose Offline.");
        }
        Ok(())
    }
}

pub type Job<T> = Arc<OnceLock<Result<T, String>>>;

#[cfg(not(target_arch = "wasm32"))]
fn worker<T: Send + Sync + 'static>(
    ctx: egui::Context,
    task: impl FnOnce(tokio::runtime::Runtime) -> Result<T, String> + Send + 'static,
) -> Job<T> {
    let job = Job::default();
    let result = job.clone();
    if let Err(error) = std::thread::Builder::new().name("hexu-ui-microvm".into()).spawn(move || {
        let answer = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .and_then(task);
        let _ = result.set(answer);
        crate::pane::wake_panes(&ctx, &[crate::pane::Pane::Composer, crate::pane::Pane::Page]);
    }) {
        let _ = job.set(Err(error.to_string()));
    }
    job
}

#[cfg(target_arch = "wasm32")]
fn unavailable<T>() -> Job<T> {
    Arc::new(OnceLock::from(Err(
        "MicroVMs are unavailable in the browser.".into(),
    )))
}

pub fn check(ctx: egui::Context) -> Job<Runtime> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        unavailable()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if cfg!(test) {
            return Arc::new(OnceLock::from(Err("smolvm probes are disabled in tests.".into())));
        }
        worker(ctx, |rt| probe::local(&rt).map_err(str::to_owned))
    }
}

pub fn check_setup(ctx: egui::Context) -> Job<Setup> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        unavailable()
    }
    #[cfg(all(not(target_arch = "wasm32"), test))]
    {
        let _ = ctx;
        Arc::new(OnceLock::from(Ok(probe::test_setup())))
    }
    #[cfg(all(not(target_arch = "wasm32"), not(test)))]
    worker(ctx, |rt| Ok(probe::inspect(&rt)))
}

pub fn launch(ctx: egui::Context, runtime: Runtime, settings: Settings, folder: String, prompt: String) -> Job<String> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (ctx, runtime, settings, folder, prompt);
        unavailable()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if cfg!(test) || !settings.enabled {
            return Arc::new(OnceLock::from(Err("VM launch is disabled.".into())));
        }
        worker(ctx, move |rt| rt.block_on(run::launch(runtime, settings, folder, prompt)))
    }
}

pub fn test_run(ctx: egui::Context, runtime: Runtime, settings: Settings) -> Job<String> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (ctx, runtime, settings);
        unavailable()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if cfg!(test) || !settings.enabled || settings.image != DEFAULT_IMAGE {
            return Arc::new(OnceLock::from(Err("The default image test run is disabled.".into())));
        }
        worker(ctx, move |rt| rt.block_on(run::test_run(runtime, settings)))
    }
}

#[derive(Default)]
pub struct Panel {
    pub target: Option<(String, String, String)>,
    pub prompt: String,
    /// Whether the task field takes the focus once it is drawn.
    pub starts_typing: bool,
    pub return_to_chat: bool,
    pub result: Option<Job<String>>,
    pub persistent: bool,
    /// Runs the task once the first look at the machine finds it running.
    pub run_when_ready: bool,
    /// The last question to the machine of the workspace.
    pub session: Option<Job<smol::Session>>,
    /// What that question does, for the reader.
    pub doing: &'static str,
    /// Whether its answer has been taken.
    pub settled: bool,
    /// The last answer that tells about the machine.
    pub machine: Option<Job<smol::Session>>,
    /// What the last task of the machine printed, or why an action failed.
    pub output: Option<Result<String, String>>,
    pub confirm_destroy: Option<String>,
}

impl Panel {
    pub fn busy(&self) -> bool {
        self.result.as_ref().is_some_and(|job| job.get().is_none())
            || self.session.as_ref().is_some_and(|job| job.get().is_none())
    }
}

#[cfg(test)]
pub(crate) fn install_setup_fixture(install: install::Install) -> Setup {
    let mut setup = probe::test_setup();
    setup.install = Some(install);
    setup
}
