//! Owner mode ("central command"): the licence issuer's own computer runs without tokens.
//!
//! The daemon looks for `<data dir>/owner.json`, `{"issuer_key_path": "/abs/path/master_key.txt"}`.
//! When that file names the issuer's Ed25519 private key and its public half is one of the
//! keys this build trusts, every licence check passes with [`owner_claims`]. A customer build
//! never has the private key, so the file alone does nothing there: an absent, unreadable or
//! foreign key leaves the normal per-account licence rules in force. The key itself is only
//! read here, never logged or copied. See docs/operations/licence.md, "Owner mode".

use std::path::Path;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::SigningKey;
use empire_core::licence::{LicenceClaims, TrustedPublicKey};
use serde::Deserialize;

pub const OWNER_FILE: &str = "owner.json";
pub const OWNER_LICENCE_ID: &str = "owner";
/// 2100-01-01: owner mode has no end, but the window still wants a date.
const OWNER_EXPIRES_AT: i64 = 4_102_444_800;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerFile {
    issuer_key_path: String,
}

/// The owner claims when `<data_dir>/owner.json` proves this computer holds the issuer key.
pub fn detect(data_dir: &Path, keys: &[TrustedPublicKey]) -> Option<LicenceClaims> {
    let text = std::fs::read_to_string(data_dir.join(OWNER_FILE)).ok()?;
    let file: OwnerFile = match serde_json::from_str(&text) {
        Ok(file) => file,
        Err(error) => {
            tracing::warn!(%error, "owner.json is invalid; owner mode is off");
            return None;
        }
    };
    let matched = match std::fs::read_to_string(&file.issuer_key_path) {
        Ok(encoded) => key_id_for(&encoded, keys),
        Err(error) => {
            tracing::warn!(%error, "owner.json: the issuer key cannot be read; owner mode is off");
            return None;
        }
    };
    match matched {
        Some(key_id) => {
            tracing::info!("owner mode: this computer holds the licence issuer key; licence checks are asleep");
            Some(owner_claims(key_id))
        }
        None => {
            tracing::warn!("owner.json: that key is not this build's issuer key; owner mode is off");
            None
        }
    }
}

/// The trusted key id whose public key is the public half of `encoded` (base64url, 32 bytes).
fn key_id_for(encoded: &str, keys: &[TrustedPublicKey]) -> Option<String> {
    let bytes: [u8; 32] = URL_SAFE_NO_PAD.decode(encoded.trim()).ok()?.try_into().ok()?;
    let public = SigningKey::from_bytes(&bytes).verifying_key();
    keys.iter()
        .find(|trusted| trusted.key == public)
        .map(|trusted| trusted.key_id.clone())
}

pub fn owner_claims(key_id: String) -> LicenceClaims {
    LicenceClaims {
        schema: 1,
        key_id,
        license_id: OWNER_LICENCE_ID.to_owned(),
        subject: "Owner (central command)".to_owned(),
        server: String::new(),
        bootstrap_x: 0,
        bootstrap_y: 0,
        issued_at: 0,
        not_before: 0,
        expires_at: OWNER_EXPIRES_AT,
        revision: 0,
        tier: OWNER_LICENCE_ID.to_owned(),
        features: vec!["*".to_owned()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyring(signing: &SigningKey) -> Vec<TrustedPublicKey> {
        vec![TrustedPublicKey {
            key_id: "k1".to_owned(),
            key: signing.verifying_key(),
        }]
    }

    fn write_owner(dir: &Path, key: &SigningKey) {
        let key_path = dir.join("issuer.txt");
        std::fs::write(&key_path, URL_SAFE_NO_PAD.encode(key.to_bytes())).unwrap();
        let json = serde_json::json!({ "issuer_key_path": key_path });
        std::fs::write(dir.join(OWNER_FILE), json.to_string()).unwrap();
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("oa-owner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_issuer_key_turns_owner_mode_on() {
        let dir = temp_dir("on");
        let issuer = SigningKey::from_bytes(&[7; 32]);
        write_owner(&dir, &issuer);
        let claims = detect(&dir, &keyring(&issuer)).expect("owner mode");
        assert_eq!(claims.license_id, OWNER_LICENCE_ID);
        assert_eq!(claims.key_id, "k1");
        assert!(claims.permits("game_network"));
    }

    #[test]
    fn a_foreign_key_or_no_file_leaves_licences_in_force() {
        let dir = temp_dir("off");
        let issuer = SigningKey::from_bytes(&[7; 32]);
        assert!(detect(&dir, &keyring(&issuer)).is_none(), "no owner.json");
        write_owner(&dir, &SigningKey::from_bytes(&[9; 32]));
        assert!(detect(&dir, &keyring(&issuer)).is_none(), "someone else's key");
        std::fs::write(dir.join(OWNER_FILE), "{\"issuer_key_path\": \"/nope\"}").unwrap();
        assert!(detect(&dir, &keyring(&issuer)).is_none(), "unreadable key");
    }
}
