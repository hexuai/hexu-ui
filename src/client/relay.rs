use super::events::emit;
use super::{DaemonEvent, next_req_id};
use crate::daemon_socket::DaemonSocket;
use crate::protocol::{
    build_access_policy_set_relay_auth, build_daemon_get_pairing_offer, build_daemon_get_status,
    build_daemon_relay_set, build_hello_proof, build_hello_with_device, hello_close_message,
    hello_rejection_message,
};
use base64::Engine as _;
use crossbeam_channel::Sender;
use serde_json::Value;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

/// Connects to an existing remote daemon, safely ensures its relay is enabled (with auth required
/// if no password is set), and retrieves its Noise_NK relay pairing offer.
pub(super) fn spawn_add_relay_to_remote(
    host_id: String,
    target_url: String,
    password: Option<String>,
    expected_server_id: Option<String>,
    tx: Sender<DaemonEvent>,
    ctx: egui::Context,
) {
    tokio::spawn(async move {
        let outcome = tokio::time::timeout(
            Duration::from_secs(20),
            run_add_relay_to_remote(&target_url, password.as_deref(), expected_server_id.as_deref()),
        )
        .await;
        match outcome {
            Ok(Ok((relay_url, server_id, key_fingerprint))) => {
                emit(
                    &tx,
                    &ctx,
                    DaemonEvent::RemoteRelayConfigured {
                        host_id,
                        relay_url,
                        server_id,
                        key_fingerprint,
                    },
                );
            }
            Ok(Err(error)) => {
                emit(&tx, &ctx, DaemonEvent::RemoteRelayFailed { host_id, error });
            }
            Err(_) => {
                emit(
                    &tx,
                    &ctx,
                    DaemonEvent::RemoteRelayFailed {
                        host_id,
                        error: "The daemon did not finish setting up relay access. Check that the host is online and the daemon is up to date.".into(),
                    },
                );
            }
        }
    });
}

pub(super) async fn next_json_message(socket: &mut DaemonSocket) -> Result<Value, String> {
    loop {
        let Some(frame) = socket.next().await else {
            return Err("Remote daemon closed the connection".into());
        };
        match frame.map_err(|err| format!("Connection error: {err}"))? {
            Message::Text(text) => {
                return serde_json::from_str(&text).map_err(|_| "Invalid JSON from remote daemon".into());
            }
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Close(frame) => {
                return Err(frame.as_ref()
                    .and_then(|f| hello_close_message(f.code.into(), &f.reason))
                    .or_else(|| crate::relay::close_reason(frame.as_ref()))
                    .unwrap_or("Remote daemon closed the connection during relay setup. Check the host's daemon logs and retry.")
                    .to_owned());
            }
            _ => {}
        }
    }
}

async fn run_add_relay_to_remote(
    target_url: &str,
    password: Option<&str>,
    expected_server_id: Option<&str>,
) -> Result<(String, Option<String>, Option<String>), String> {
    let (mut socket, server_id, password_configured) =
        authenticated_socket(target_url, password, expected_server_id).await?;
    // 2. Check current relay status.
    let status_req = next_req_id("rstat");
    socket
        .send_json(build_daemon_get_status(&status_req))
        .await
        .map_err(|_| "Could not query remote daemon status".to_owned())?;
    let relay_enabled = loop {
        let val = next_json_message(&mut socket).await?;
        if val.get("type").and_then(Value::as_str) == Some("session")
            && let Some(msg) = val.get("message")
            && let Some(payload) = msg.get("payload")
            && payload.get("requestId").and_then(Value::as_str) == Some(status_req.as_str())
        {
            let mtype = msg.get("type").and_then(Value::as_str).unwrap_or("");
            if mtype == "rpc_error" {
                let err = payload
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Remote daemon refused status request");
                return Err(err.to_owned());
            }
            if mtype == "daemon.get_status.response" {
                break payload
                    .pointer("/relay/enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            }
        }
    };

    // 3. If relay is currently disabled, safely require auth (when passwordless) and enable relay.
    if !relay_enabled {
        if !password_configured {
            let pol_req = next_req_id("rpol");
            socket
                .send_json(build_access_policy_set_relay_auth(&pol_req))
                .await
                .map_err(|_| "Could not protect remote relay access".to_owned())?;
            loop {
                let val = next_json_message(&mut socket).await?;
                if val.get("type").and_then(Value::as_str) == Some("session")
                    && let Some(msg) = val.get("message")
                    && let Some(payload) = msg.get("payload")
                    && payload.get("requestId").and_then(Value::as_str) == Some(pol_req.as_str())
                {
                    let mtype = msg.get("type").and_then(Value::as_str).unwrap_or("");
                    if mtype == "rpc_error" {
                        let err = payload
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("Could not secure relay access on remote daemon");
                        return Err(format!(
                            "Refusing to enable unprotected relay: {err}"
                        ));
                    }
                    break;
                }
            }
        }

        let set_req = next_req_id("rset");
        socket
            .send_json(build_daemon_relay_set(&set_req, true))
            .await
            .map_err(|_| "Could not enable relay on remote daemon".to_owned())?;
        loop {
            let val = next_json_message(&mut socket).await?;
            if val.get("type").and_then(Value::as_str) == Some("session")
                && let Some(msg) = val.get("message")
                && let Some(payload) = msg.get("payload")
                && payload.get("requestId").and_then(Value::as_str) == Some(set_req.as_str())
            {
                let mtype = msg.get("type").and_then(Value::as_str).unwrap_or("");
                if mtype == "rpc_error" {
                    let err = payload
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("Could not enable relay on remote daemon");
                    return Err(err.to_owned());
                }
                break;
            }
        }
    }

    // 4. Fetch Noise_NK relay pairing offer.
    let offer_req = next_req_id("roffer");
    socket
        .send_json(build_daemon_get_pairing_offer(&offer_req))
        .await
        .map_err(|_| "Could not request relay pairing offer".to_owned())?;
    let offer_url = loop {
        let val = next_json_message(&mut socket).await?;
        if val.get("type").and_then(Value::as_str) == Some("session")
            && let Some(msg) = val.get("message")
            && let Some(payload) = msg.get("payload")
            && payload.get("requestId").and_then(Value::as_str) == Some(offer_req.as_str())
        {
            let mtype = msg.get("type").and_then(Value::as_str).unwrap_or("");
            if mtype == "rpc_error" {
                let err = payload
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Remote daemon refused pairing offer request");
                return Err(err.to_owned());
            }
            if mtype == "daemon.get_pairing_offer.response" {
                let url = payload
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                if url.is_empty() {
                    return Err("Relay is not enabled on the remote daemon".into());
                }
                break url;
            }
        }
    };

    crate::connection::Connection::parse(&offer_url)
        .map_err(|err| format!("Remote daemon returned an invalid relay offer: {err}"))?;
    let key_fingerprint = crate::config::relay_key_fingerprint(&offer_url)
        .ok_or_else(|| "Remote daemon offer did not include relay encryption keys".to_owned())?;

    let _ = socket.close().await;
    Ok((
        offer_url,
        (!server_id.is_empty()).then_some(server_id),
        Some(key_fingerprint),
    ))
}


pub(super) async fn authenticated_socket(
    target_url: &str,
    password: Option<&str>,
    expected_server_id: Option<&str>,
) -> Result<(DaemonSocket, String, bool), String> {
    let pinned_key = crate::connection::Connection::parse(target_url)
        .ok()
        .and_then(|conn| conn.relay)
        .map(|r| base64::engine::general_purpose::STANDARD.encode(r.key));

    let (mut socket, daemon_password) = DaemonSocket::connect(target_url, password).await?;
    let dev = crate::device_auth::DeviceIdentity::global();
    let client_id = format!("hexu-ui-directory-{}", next_req_id("cid"));
    let hello = build_hello_with_device(
        &client_id,
        daemon_password.as_deref(),
        None,
        None,
        false,
        Some((dev.public_key_b64(), dev.label())),
    );
    // These auxiliary clients consume JSON sessions only.
    let mut hello: Value = serde_json::from_str(&hello).expect("generated hello");
    if let Some(caps) = hello["capabilities"].as_object_mut() {
        caps.remove("turbopaseo");
        caps.remove("turbopaseo_version");
        caps.remove("tp3_zstd");
    }
    socket
        .send(Message::Text(hello.to_string().into()))
        .await
        .map_err(|_| "Could not send handshake to remote daemon".to_owned())?;

    // 1. Complete optional hello.challenge and wait for server_info.
    let (server_id, password_configured) = loop {
        let val = next_json_message(&mut socket).await?;
        let top = val.get("type").and_then(Value::as_str).unwrap_or("");
        if top == "hello.challenge" {
            let nonce = val
                .get("nonce")
                .and_then(Value::as_str)
                .ok_or_else(|| "Malformed challenge from remote daemon".to_owned())?;
            let daemon_pub = val
                .get("daemonPublicKeyB64")
                .and_then(Value::as_str)
                .ok_or_else(|| "Malformed challenge key from remote daemon".to_owned())?;
            let sid = val.get("serverId").and_then(Value::as_str).unwrap_or("");
            if let Some(expected) = pinned_key.as_deref()
                && expected != daemon_pub
            {
                return Err("The daemon key differs from the pairing link. Verify the host and get a fresh pairing link.".into());
            }
            let sig = dev.sign_challenge(sid, daemon_pub, nonce);
            socket
                .send(Message::Text(build_hello_proof(&sig).into()))
                .await
                .map_err(|_| "Could not send device proof to remote daemon".to_owned())?;
            continue;
        }
        if top == "hello.rejected" {
            return Err(hello_rejection_message(&val));
        }
        if top == "session"
            && let Some(msg) = val.get("message")
            && msg.get("type").and_then(Value::as_str) == Some("status")
            && let Some(payload) = msg.get("payload")
            && payload.get("status").and_then(Value::as_str) == Some("server_info")
        {
            let sid = payload
                .get("serverId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if let Some(expected) = expected_server_id.filter(|s| !s.is_empty())
                && !sid.is_empty()
                && sid != expected
            {
                return Err("Remote daemon identity did not match saved host".into());
            }
            let pw_cfg = payload
                .get("passwordConfigured")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            break (sid, pw_cfg);
        }
    };

    Ok((socket, server_id, password_configured))
}
