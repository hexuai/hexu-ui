//! Background hosts subscribe only to workspace changes. Dropping the subscription closes the socket.
use super::{DaemonEvent, next_req_id, relay, requests::Requests, session};
use crate::{config::SavedHost, protocol::build_fetch_workspaces};
use std::{sync::LazyLock, time::Duration};
use tokio::runtime::Runtime;

static DIRECTORY_RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("hexu-directories")
        .enable_all()
        .build()
        .expect("workspace directory runtime")
});

pub(crate) struct Subscription {
    pub host: SavedHost,
    pub events: crossbeam_channel::Receiver<DaemonEvent>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Subscription {
    /// Asks `host` at its own address, then through `relay`, like opening it does.
    pub fn start(host: SavedHost, relay: Option<String>, ctx: egui::Context) -> Self {
        let (tx, events) = crossbeam_channel::unbounded();
        let mut target = host.clone();
        let routes: Vec<String> = std::iter::once(host.ws_url.clone()).chain(relay).collect();
        let task = DIRECTORY_RUNTIME.spawn(async move {
            let mut wait = 1;
            for at in (0..routes.len()).cycle() {
                target.ws_url.clone_from(&routes[at]);
                let result = subscribe(&target, &tx, &ctx, &mut wait).await;
                let reason = result.unwrap_err();
                let locked = super::password_needed(&reason);
                if !locked && at + 1 < routes.len() {
                    continue;
                }
                super::events::emit(&tx, &ctx, DaemonEvent::Disconnected { reason });
                if locked {
                    return;
                }
                tokio::time::sleep(Duration::from_secs(wait)).await;
                wait = (wait * 2).min(60);
            }
        });
        Self { host, events, task }
    }
}

async fn subscribe(
    host: &SavedHost,
    tx: &crossbeam_channel::Sender<DaemonEvent>,
    ctx: &egui::Context,
    wait: &mut u64,
) -> Result<(), String> {
    let connect = relay::authenticated_socket(
        &host.ws_url,
        host.password.as_deref(),
        host.server_id.as_deref(),
    );
    let (mut socket, _, _) = tokio::time::timeout(Duration::from_secs(20), connect)
        .await
        .map_err(|_| "Host timed out")??;
    let id = next_req_id("directory");
    socket
        .send_json(build_fetch_workspaces(&id))
        .await
        .map_err(|_| "Request failed")?;
    let mut requests = Requests::default();
    loop {
        let frame = relay::next_json_message(&mut socket).await?;
        let msg = &frame["message"];
        let kind = msg["type"].as_str().unwrap_or_default();
        let payload = &msg["payload"];
        match kind {
            "fetch_workspaces_response" => *wait = 1,
            "workspace_update" => {}
            "rpc_error" if payload["requestId"] == id => {
                return Err("Workspace request failed".into());
            }
            _ => continue,
        }
        session::handle_inbound_session_value(kind, payload, tx, ctx, &mut requests);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_out_of_reach_is_asked_through_its_relay() {
        let closed = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let relay = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = SavedHost { ws_url: format!("ws://{}/ws", closed()), ..Default::default() };
        let route = format!("ws://{}/ws", relay.local_addr().unwrap());
        let sub = Subscription::start(host, Some(route), egui::Context::default());
        relay.accept().expect("the second route is tried");
        assert!(sub.events.try_recv().is_err(), "the host is not offline before all routes failed");
    }
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio_tungstenite::tungstenite::Message;

    #[tokio::test]
    async fn directory_receives_initial_list_and_live_changes() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = SavedHost {
            ws_url: format!("ws://{}/ws", listener.local_addr().unwrap()),
            server_id: Some("test".into()),
            ..Default::default()
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut delay = 2;
        let ctx = egui::Context::default();
        let server = async {
            let accept = async || {
                let (stream, _) = listener.accept().await.unwrap();
                tokio_tungstenite::accept_async(stream).await.unwrap()
            };
            drop(accept().await);
            let mut daemon = accept().await;
            let hello = daemon.next().await.unwrap().unwrap();
            let hello: Value = serde_json::from_str(hello.to_text().unwrap()).unwrap();
            assert_eq!(hello["type"], "hello");
            let session = |kind: &str, payload: Value| {
                Message::Text(
                    json!({
                        "type":"session","message":{"type":kind,"payload":payload}
                    })
                    .to_string()
                    .into(),
                )
            };
            daemon
                .send(session(
                    "status",
                    json!({"status":"server_info","serverId":"test"}),
                ))
                .await
                .unwrap();
            let fetch = daemon.next().await.unwrap().unwrap();
            assert!(
                fetch
                    .to_text()
                    .unwrap()
                    .contains("fetch_workspaces_request")
            );
            daemon
                .send(session("fetch_workspaces_response", json!({"entries":[]})))
                .await
                .unwrap();
            daemon
                .send(session(
                    "workspace_update",
                    json!({"kind":"remove","id":"w"}),
                ))
                .await
                .unwrap();
            daemon.close(None).await.unwrap();
        };
        tokio::time::timeout(Duration::from_secs(8), async {
            let (_, result) = tokio::join!(server, subscribe(&host, &tx, &ctx, &mut delay));
            assert!(result.is_err());
        })
        .await
        .unwrap();
        assert!(matches!(
            rx.try_recv(),
            Ok(DaemonEvent::WorkspacesSnapshot { .. })
        ));
        assert!(matches!(rx.try_recv(),Ok(DaemonEvent::WorkspaceRemove{id,..}) if id=="w"));
    }
}
