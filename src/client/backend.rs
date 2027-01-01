//! A backend connects the window to one kind of agent server. The window sends [`UiCommand`]s and
//! gets [`DaemonEvent`]s, whatever the server speaks. `docs/reference/backends.md` lists what a new
//! backend has to do.

#[cfg(test)]
mod tests;

use super::paseo::Paseo;
use super::{DaemonEvent, UiCommand};
use crossbeam_channel::Sender;
use std::future::Future;
use std::pin::Pin;
use tokio::sync::mpsc;

/// All backends. An address goes to the first that takes it, and Paseo takes every address, so it
/// stays last.
static BACKENDS: &[&dyn Backend] = &[&Paseo];

pub(super) type Running<'a> = Pin<Box<dyn Future<Output = Exit> + Send + 'a>>;

pub(super) trait Backend: Send + Sync {
    /// Whether it serves this kind of address, valid or not. Backends other than Paseo need a scheme
    /// of their own.
    fn takes(&self, url: &str) -> bool;

    /// Checks an address the user typed. The error is shown to them.
    fn check(&self, url: &str) -> Result<Address, &'static str>;

    /// The address without its secrets, as [`DaemonEvent::Connecting`] names it.
    fn shown(&self, url: &str) -> String {
        url.to_owned()
    }

    /// Serves `link.url`, and reconnects by itself, until the window closes or moves to an address
    /// that is not [`Link::is_own`].
    fn run<'a>(&'a self, link: &'a mut Link) -> Running<'a>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Address {
    Plain,
    /// It may hold a secret, so it is not written to disk.
    Secret,
}

pub(super) enum Exit {
    WindowClosed,
    /// `Link::url` belongs to another backend, which goes on with the rest of the link.
    HostSwitched,
}

/// What a backend shares with the window. It outlives the backend.
pub(super) struct Link {
    pub(super) url: String,
    pub(super) password: Option<String>,
    pub(super) cmd_rx: mpsc::UnboundedReceiver<UiCommand>,
    pub(super) event_tx: Sender<DaemonEvent>,
    pub(super) egui_ctx: egui::Context,
    pub(super) browser_host: Option<crate::browser::BrowserHandle>,
    /// Commands from before the switch, in order. The backend treats them as given while it is not
    /// connected. The first ones repeat the state of the window, such as whether alerts are on.
    pub(super) waiting: Vec<UiCommand>,
    /// Failures of the last connection, to send after [`DaemonEvent::Connecting`].
    pub(super) owed: Vec<DaemonEvent>,
    /// Another backend served the window before.
    pub(super) is_handover: bool,
    backends: &'static [&'static dyn Backend],
    current: usize,
}

impl Link {
    /// Whether the running backend serves this address.
    pub(super) fn is_own(&self, url: &str) -> bool {
        find(self.backends, url) == self.current
    }
}

fn find(backends: &[&dyn Backend], url: &str) -> usize {
    backends.iter().position(|backend| backend.takes(url)).unwrap_or(backends.len() - 1)
}

fn backend_for(url: &str) -> &'static dyn Backend {
    BACKENDS[find(BACKENDS, url)]
}

/// Checks an address the user typed. The error is shown to them.
pub fn check_address(url: &str) -> Result<Address, &'static str> {
    backend_for(url).check(url)
}

/// The address as [`DaemonEvent::Connecting`] names it, without secrets.
pub fn shown_address(url: &str) -> String {
    backend_for(url).shown(url)
}

pub(super) async fn run_client_loop(
    url: String,
    password: Option<String>,
    cmd_rx: mpsc::UnboundedReceiver<UiCommand>,
    event_tx: Sender<DaemonEvent>,
    egui_ctx: egui::Context,
    browser_host: Option<crate::browser::BrowserHandle>,
) {
    run_backends(BACKENDS, url, password, cmd_rx, event_tx, egui_ctx, browser_host).await;
}

async fn run_backends(
    backends: &'static [&'static dyn Backend],
    url: String,
    password: Option<String>,
    cmd_rx: mpsc::UnboundedReceiver<UiCommand>,
    event_tx: Sender<DaemonEvent>,
    egui_ctx: egui::Context,
    browser_host: Option<crate::browser::BrowserHandle>,
) {
    let mut link = Link {
        current: find(backends, &url),
        url,
        password,
        cmd_rx,
        event_tx,
        egui_ctx,
        browser_host,
        waiting: Vec::new(),
        owed: Vec::new(),
        is_handover: false,
        backends,
    };
    while let Exit::HostSwitched = backends[link.current].run(&mut link).await {
        link.current = find(backends, &link.url);
        link.is_handover = true;
    }
}
