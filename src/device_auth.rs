//! Persistent Ed25519 device identity for authenticated LAN and relay connections.

use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::OnceLock;

const DEVICE_AUTH_TRANSCRIPT_PREFIX: &str = "paseo-device-auth/1";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredDeviceKey {
    v: u8,
    alg: String,
    pkcs8_b64: String,
}

pub struct DeviceIdentity {
    keypair: Ed25519KeyPair,
    public_key_b64: String,
    label: String,
}

static DEVICE_IDENTITY: OnceLock<DeviceIdentity> = OnceLock::new();

impl DeviceIdentity {
    pub fn global() -> &'static Self {
        DEVICE_IDENTITY.get_or_init(Self::load_or_create)
    }

    pub fn public_key_b64(&self) -> &str {
        &self.public_key_b64
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// Signs a daemon `hello.challenge` transcript with this device's Ed25519 key.
    pub fn sign_challenge(
        &self,
        server_id: &str,
        daemon_public_key_b64: &str,
        nonce: &str,
    ) -> String {
        let transcript = format!(
            "{DEVICE_AUTH_TRANSCRIPT_PREFIX}\0{server_id}\0{daemon_public_key_b64}\0{nonce}"
        );
        let sig = self.keypair.sign(transcript.as_bytes());
        STANDARD.encode(sig.as_ref())
    }

    fn key_path() -> Option<PathBuf> {
        if cfg!(test) {
            return None;
        }
        crate::config::AppConfig::config_path_opt()?
            .parent()
            .map(|dir| dir.join("device-key.json"))
    }

    fn load_or_create() -> Self {
        let keypair = Self::key_path()
            .and_then(|path| match load_or_publish(&path) {
                Ok(keypair) => Some(keypair),
                Err(err) => {
                    log::warn!(
                        "could not load or save device key at {}: {err}",
                        path.display()
                    );
                    None
                }
            })
            .unwrap_or_else(|| generate_key().0);
        Self {
            public_key_b64: STANDARD.encode(keypair.public_key().as_ref()),
            keypair,
            label: default_device_label(),
        }
    }
}

fn generate_key() -> (Ed25519KeyPair, StoredDeviceKey) {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("system RNG failed for Ed25519");
    let keypair =
        Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("generated Ed25519 PKCS#8 invalid");
    (
        keypair,
        StoredDeviceKey {
            v: 1,
            alg: "ed25519".into(),
            pkcs8_b64: STANDARD.encode(pkcs8.as_ref()),
        },
    )
}

fn decode_key(raw: &[u8]) -> Option<Ed25519KeyPair> {
    let stored = serde_json::from_slice::<StoredDeviceKey>(raw).ok()?;
    if stored.v != 1 || stored.alg != "ed25519" {
        return None;
    }
    let pkcs8 = STANDARD.decode(stored.pkcs8_b64.as_bytes()).ok()?;
    Ed25519KeyPair::from_pkcs8(&pkcs8).ok()
}

fn load_or_publish(path: &std::path::Path) -> std::io::Result<Ed25519KeyPair> {
    use std::io;
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("device key has no parent"))?;
    let _lock = crate::session::lock_private(dir, ".device-key.lock")?;
    match std::fs::read(path) {
        Ok(raw) => {
            if let Some(keypair) = decode_key(&raw) {
                return Ok(keypair);
            }
            crate::session::set_aside(path, &"invalid or unsupported device key");
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let (keypair, stored) = generate_key();
    let temp = crate::session::write_beside(path, &serde_json::to_vec(&stored)?, 0o600)?;
    let published = std::fs::hard_link(&temp, path);
    let _ = std::fs::remove_file(temp);
    match published {
        Ok(()) => {
            #[cfg(unix)]
            std::fs::File::open(dir)?.sync_all()?;
            Ok(keypair)
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => decode_key(&std::fs::read(path)?)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "could not decode existing device key",
                )
            }),
        Err(err) => Err(err),
    }
}

fn default_device_label() -> String {
    let host = std::env::var("HOSTNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    match host {
        Some(h) => format!("hexu ({h})"),
        None => "hexu Desktop".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ED25519, UnparsedPublicKey};

    #[test]
    fn concurrent_creators_publish_one_identity_and_quarantine_invalid_keys() {
        let dir = std::env::temp_dir().join(crate::client::next_req_id("test-device-key"));
        let path = dir.join("device-key.json");
        std::fs::create_dir(&dir).unwrap();
        let broken = br#"{"v":2}"#;
        std::fs::write(&path, broken).unwrap();
        let barrier = std::sync::Barrier::new(2);
        let keys = std::thread::scope(|scope| {
            let create = || {
                barrier.wait();
                load_or_publish(&path)
                    .unwrap()
                    .public_key()
                    .as_ref()
                    .to_vec()
            };
            let other = scope.spawn(create);
            [create(), other.join().unwrap()]
        });
        assert_eq!(keys[0], keys[1]);
        assert_eq!(
            std::fs::read(dir.join("device-key.json.broken")).unwrap(),
            broken
        );
        assert_eq!(
            decode_key(&std::fs::read(&path).unwrap())
                .unwrap()
                .public_key()
                .as_ref(),
            keys[0]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn signs_paseo_device_auth_transcript_verifiably() {
        let id = DeviceIdentity::load_or_create();
        let pub_bytes = STANDARD.decode(id.public_key_b64()).expect("valid b64 pubkey");
        assert_eq!(pub_bytes.len(), 32);

        let sig_b64 = id.sign_challenge("srv_test", "daemonPubKey==", "nonce-123");
        let sig_bytes = STANDARD.decode(&sig_b64).expect("valid b64 sig");
        assert_eq!(sig_bytes.len(), 64);

        let transcript = "paseo-device-auth/1\0srv_test\0daemonPubKey==\0nonce-123";
        let verifier = UnparsedPublicKey::new(&ED25519, &pub_bytes);
        verifier
            .verify(transcript.as_bytes(), &sig_bytes)
            .expect("signature should verify against canonical transcript");
        assert!(
            verifier
                .verify(b"paseo-device-auth/1\0srv_other\0daemonPubKey==\0nonce-123", &sig_bytes)
                .is_err()
        );
    }
}
