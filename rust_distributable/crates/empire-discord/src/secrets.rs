//! Where a linked account's password is kept: the macOS login Keychain.
//!
//! The service itself never stores a password (the window asks each time). Starting a bot from
//! Discord while the account is signed out needs one, so linking an account saves it in the
//! Keychain under the service name [`KEYCHAIN_SERVICE`] and the account id. Nothing else is
//! written anywhere: not the database, not a file, not a log.
//!
//! The item is written and read through `/usr/bin/security`, so the Keychain's access list
//! names that Apple-signed tool rather than our binary; a rebuilt service reads it without a
//! "allow access" prompt nobody is there to click. The password goes in on stdin as hex
//! (`security -i`, `add-generic-password -X`), never on a command line other processes can see.
//!
//! The item's data is the password's UTF-8 bytes written as hex text, not the raw bytes:
//! `find-generic-password -w` prints non-ASCII data as hex but ASCII as is, so raw bytes would be
//! ambiguous to read back ("cafe" vs. a password that hex-decodes to it). Hex text never is.

use std::future::Future;
use std::process::Stdio;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::control::{ControlError, ControlResult, Secret};

pub const KEYCHAIN_SERVICE: &str = "OpenAuto Discord";
const SECURITY: &str = "/usr/bin/security";

pub trait SecretStore: Send + Sync + 'static {
    fn save(&self, account_id: &str, password: &Secret) -> impl Future<Output = ControlResult<()>> + Send;
    fn load(&self, account_id: &str) -> impl Future<Output = ControlResult<Option<Secret>>> + Send;
    fn delete(&self, account_id: &str) -> impl Future<Output = ControlResult<()>> + Send;
}

/// The login Keychain, through `/usr/bin/security`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Keychain;

/// Lower-case hex, the form `add-generic-password -X` takes.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// The inverse of [`hex`]; `None` for anything that is not even-length hex.
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(text.get(at..at + 2)?, 16).ok()).collect()
}

/// Account ids are canonical (lower case, trimmed) but come from user input once: keep the
/// interactive command line unambiguous by refusing anything that needs quoting.
fn safe_account(account_id: &str) -> ControlResult<&str> {
    if !account_id.is_empty() && account_id.chars().all(|c| c.is_ascii_alphanumeric() || "._-@".contains(c)) {
        Ok(account_id)
    } else {
        Err(ControlError::new("this account name cannot be stored in the Keychain"))
    }
}

impl SecretStore for Keychain {
    async fn save(&self, account_id: &str, password: &Secret) -> ControlResult<()> {
        let account = safe_account(account_id)?;
        let line = format!(
            "add-generic-password -U -s \"{KEYCHAIN_SERVICE}\" -a {account} -X {}\n",
            hex(hex(password.expose().as_bytes()).as_bytes())
        );
        let mut child = Command::new(SECURITY)
            .arg("-i")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| ControlError::new(format!("Keychain unavailable: {error}")))?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let line = Secret::new(line);
        stdin.write_all(line.expose().as_bytes()).await.map_err(keychain_error)?;
        drop(stdin);
        let mut stderr = String::new();
        if let Some(mut pipe) = child.stderr.take() {
            let _ = pipe.read_to_string(&mut stderr).await;
        }
        let status = child.wait().await.map_err(keychain_error)?;
        // `security -i` exits 0 even when a command fails, so its stderr is the verdict.
        if status.success() && stderr.trim().is_empty() {
            Ok(())
        } else {
            Err(ControlError::new(format!("Keychain refused the password: {}", stderr.trim())))
        }
    }

    async fn load(&self, account_id: &str) -> ControlResult<Option<Secret>> {
        let account = safe_account(account_id)?;
        let output = Command::new(SECURITY)
            .args(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", account, "-w"])
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(keychain_error)?;
        if !output.status.success() {
            // 44: errSecItemNotFound.
            return if output.status.code() == Some(44) {
                Ok(None)
            } else {
                Err(ControlError::new("Keychain refused to read the password"))
            };
        }
        let stored = Secret::new(String::from_utf8_lossy(&output.stdout).trim_end().to_owned());
        let bytes = unhex(stored.expose()).ok_or_else(|| ControlError::new("stored password is unreadable; link the account again"))?;
        let text = String::from_utf8(bytes).map_err(|_| ControlError::new("stored password is not text"))?;
        Ok(Some(Secret::new(text)))
    }

    async fn delete(&self, account_id: &str) -> ControlResult<()> {
        let account = safe_account(account_id)?;
        let _ = Command::new(SECURITY)
            .args(["delete-generic-password", "-s", KEYCHAIN_SERVICE, "-a", account])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        Ok(())
    }
}

fn keychain_error(error: std::io::Error) -> ControlError {
    ControlError::new(format!("Keychain unavailable: {error}"))
}

/// In memory only; for tests.
#[derive(Debug, Default)]
pub struct MemorySecrets(std::sync::Mutex<std::collections::HashMap<String, Secret>>);

impl SecretStore for MemorySecrets {
    async fn save(&self, account_id: &str, password: &Secret) -> ControlResult<()> {
        self.0.lock().unwrap().insert(account_id.to_owned(), password.clone());
        Ok(())
    }

    async fn load(&self, account_id: &str) -> ControlResult<Option<Secret>> {
        Ok(self.0.lock().unwrap().get(account_id).cloned())
    }

    async fn delete(&self, account_id: &str) -> ControlResult<()> {
        self.0.lock().unwrap().remove(account_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_covers_every_byte_so_quotes_and_spaces_need_no_escaping() {
        assert_eq!(hex(b"a \"b'\n"), "6120226227 0a".replace(' ', ""));
        assert_eq!(hex("é".as_bytes()), "c3a9");
        assert_eq!(unhex(&hex("p@ss w\"ord'é".as_bytes())).unwrap(), "p@ss w\"ord'é".as_bytes());
        assert_eq!(unhex("abc"), None);
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn account_names_that_would_need_quoting_are_refused() {
        assert!(safe_account("ventrilo").is_ok());
        assert!(safe_account("furox_2022").is_ok());
        assert!(safe_account("a b").is_err());
        assert!(safe_account("a\"; delete").is_err());
        assert!(safe_account("").is_err());
    }

    /// Round trip through the real Keychain. Writes an item, so only on request:
    /// `cargo test -p empire-discord -- --ignored keychain`.
    #[tokio::test]
    #[ignore]
    async fn keychain_round_trip() {
        let account = "openauto-selftest";
        let password = Secret::new("p@ss w\"ord'é");
        Keychain.save(account, &password).await.unwrap();
        assert_eq!(Keychain.load(account).await.unwrap(), Some(password));
        Keychain.delete(account).await.unwrap();
        assert_eq!(Keychain.load(account).await.unwrap(), None);
    }
}
