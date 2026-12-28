//! Cross-platform OS Keyring credential storage for `omega-dashboard`.
//!
//! Stores provider API keys exclusively inside the operating system's native
//! encrypted credential vault:
//! - **Linux**: Freedesktop Secret Service (GNOME Keyring / KDE KWallet) via pure-Rust `zbus 6.x`.
//! - **macOS**: Apple Keychain (`apple-native-keyring-store`).
//! - **Windows**: Windows Credential Manager (`windows-native-keyring-store`).
//!
//! API key values are NEVER written to `prefs.json`, `plan_state.json`, logs, or
//! child process environment variables.

use crate::prefs::sanitize_env_var_name;
use keyring_core::{CredentialStore, Entry, Error as KeyringError};
use std::sync::Arc;

/// Service identifier registered in the OS Keyring.
pub(crate) const KEYRING_SERVICE: &str = "omega-cognitive-studio";

/// Maximum accepted API key length (defensive bound against accidental clipboard paste of huge blobs).
const MAX_API_KEY_LEN: usize = 4096;

/// Human-readable description of the active platform keyring backend.
pub(crate) const fn platform_keyring_label() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "Linux Secret Service (GNOME Keyring / KDE KWallet)"
    }
    #[cfg(target_os = "macos")]
    {
        "macOS Keychain"
    }
    #[cfg(target_os = "windows")]
    {
        "Windows Credential Manager"
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        "Unavailable on this OS (session memory / env fallback)"
    }
}

/// Computes an isolated OS Keyring account name scoped by provider preset and
/// sanitized env-var slot so keys from one provider (e.g. `openai`) can never be
/// inadvertently sent to another provider (e.g. `custom`).
pub(crate) fn keyring_account_for(preset_id: &str, env_var_name: &str) -> String {
    let clean_preset: String = preset_id
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .map(|c| c.to_ascii_lowercase())
        .take(32)
        .collect();
    let preset_part = if clean_preset.is_empty() {
        "custom"
    } else {
        clean_preset.as_str()
    };
    let clean_env = sanitize_env_var_name(env_var_name);
    let slot = if clean_env.is_empty() {
        "default"
    } else {
        clean_env.as_str()
    };
    format!("provider:{preset_part}:{slot}")
}

/// Computes an isolated OS Keyring account name for an HTTP MCP server's Bearer token
/// (`mcp:<server>:<env_slot>`), strictly separated from LLM `provider:` slots.
pub(crate) fn keyring_account_for_mcp(server_name: &str, env_var_name: &str) -> String {
    let clean_server: String = server_name
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .map(|c| c.to_ascii_lowercase())
        .take(48)
        .collect();
    let server_part = if clean_server.is_empty() {
        "mcp-server"
    } else {
        clean_server.as_str()
    };
    let clean_env = sanitize_env_var_name(env_var_name);
    let slot = if clean_env.is_empty() {
        "bearer"
    } else {
        clean_env.as_str()
    };
    format!("mcp:{server_part}:{slot}")
}

/// Validates a candidate API key before storing it in the OS Keyring.
pub(crate) fn validate_secret_value(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("API key is empty.".into());
    }
    if trimmed.len() > MAX_API_KEY_LEN {
        return Err(format!(
            "API key exceeds {MAX_API_KEY_LEN} bytes (check clipboard content)."
        ));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err("API key must not contain newline or control characters.".into());
    }
    Ok(trimmed.to_string())
}

/// Abstract secret vault used by `Agent Studio` (backed by [`OsKeyringStore`] in
/// production and an in-memory mock in headless unit tests).
pub(crate) trait SecretVault: Send + Sync {
    fn backend_label(&self) -> &'static str;
    fn get_secret(&self, account: &str) -> Result<Option<String>, String>;
    fn set_secret(&self, account: &str, secret: &str) -> Result<(), String>;
    fn delete_secret(&self, account: &str) -> Result<bool, String>;
}

/// Production OS Keyring vault using `keyring-core` with the platform's native store.
pub(crate) struct OsKeyringStore;

impl OsKeyringStore {
    fn open_store() -> Result<Arc<CredentialStore>, String> {
        #[cfg(target_os = "linux")]
        {
            let store = zbus_secret_service_keyring_store::Store::new()
                .map_err(|e| format!("Linux Secret Service unavailable: {e}"))?;
            Ok(store)
        }
        #[cfg(target_os = "macos")]
        {
            let store = apple_native_keyring_store::keychain::Store::new()
                .map_err(|e| format!("macOS Keychain unavailable: {e}"))?;
            Ok(store)
        }
        #[cfg(target_os = "windows")]
        {
            let store = windows_native_keyring_store::Store::new()
                .map_err(|e| format!("Windows Credential Manager unavailable: {e}"))?;
            Ok(store)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            Err("OS Keyring is not supported on this operating system.".into())
        }
    }

    fn open_entry(account: &str) -> Result<Entry, String> {
        let store = Self::open_store()?;
        Entry::new_in_store(&store, KEYRING_SERVICE, account)
            .map_err(|e| format!("keyring entry error: {e}"))
    }
}

impl SecretVault for OsKeyringStore {
    fn backend_label(&self) -> &'static str {
        platform_keyring_label()
    }

    fn get_secret(&self, account: &str) -> Result<Option<String>, String> {
        let entry = Self::open_entry(account)?;
        match entry.get_password() {
            Ok(secret) => {
                let trimmed = secret.trim();
                if trimmed.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(trimmed.to_string()))
                }
            }
            Err(KeyringError::NoEntry) => Ok(None),
            Err(err) => Err(format!("read OS keyring failed: {err}")),
        }
    }

    fn set_secret(&self, account: &str, secret: &str) -> Result<(), String> {
        let clean = validate_secret_value(secret)?;
        let entry = Self::open_entry(account)?;
        entry
            .set_password(&clean)
            .map_err(|e| format!("write OS keyring failed: {e}"))
    }

    fn delete_secret(&self, account: &str) -> Result<bool, String> {
        let entry = Self::open_entry(account)?;
        match entry.delete_credential() {
            Ok(()) => Ok(true),
            Err(KeyringError::NoEntry) => Ok(false),
            Err(err) => Err(format!("delete OS keyring entry failed: {err}")),
        }
    }
}

/// Returns the default production OS Keyring vault handle.
pub(crate) fn default_vault() -> Arc<dyn SecretVault> {
    Arc::new(OsKeyringStore)
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// In-memory mock vault for deterministic headless tests without a system daemon.
    #[derive(Default)]
    pub(crate) struct MockSecretVault {
        entries: Mutex<HashMap<String, String>>,
        unavailable_reason: Option<String>,
    }

    impl MockSecretVault {
        pub(crate) fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }

        pub(crate) fn unavailable(reason: impl Into<String>) -> Arc<Self> {
            Arc::new(Self {
                entries: Mutex::new(HashMap::new()),
                unavailable_reason: Some(reason.into()),
            })
        }
    }

    impl SecretVault for MockSecretVault {
        fn backend_label(&self) -> &'static str {
            "In-Memory Test Vault"
        }

        fn get_secret(&self, account: &str) -> Result<Option<String>, String> {
            if let Some(ref err) = self.unavailable_reason {
                return Err(err.clone());
            }
            let guard = self
                .entries
                .lock()
                .map_err(|_| "mock vault lock poisoned")?;
            Ok(guard.get(account).cloned())
        }

        fn set_secret(&self, account: &str, secret: &str) -> Result<(), String> {
            if let Some(ref err) = self.unavailable_reason {
                return Err(err.clone());
            }
            let clean = validate_secret_value(secret)?;
            let mut guard = self
                .entries
                .lock()
                .map_err(|_| "mock vault lock poisoned")?;
            guard.insert(account.to_string(), clean);
            Ok(())
        }

        fn delete_secret(&self, account: &str) -> Result<bool, String> {
            if let Some(ref err) = self.unavailable_reason {
                return Err(err.clone());
            }
            let mut guard = self
                .entries
                .lock()
                .map_err(|_| "mock vault lock poisoned")?;
            Ok(guard.remove(account).is_some())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::MockSecretVault;
    use super::*;

    #[test]
    fn keyring_accounts_isolate_providers_and_reject_raw_secret_env_names() {
        assert_eq!(
            keyring_account_for("openai", "OPENAI_API_KEY"),
            "provider:openai:OPENAI_API_KEY"
        );
        assert_eq!(
            keyring_account_for("custom", "OPENAI_API_KEY"),
            "provider:custom:OPENAI_API_KEY"
        );
        // Raw secret accidentally typed in env box is sanitized to "default" so it never
        // leaks into the keyring account label.
        assert_eq!(
            keyring_account_for("custom", "sk-live-secret-token"),
            "provider:custom:default"
        );
    }

    #[test]
    fn secret_validation_and_mock_vault_roundtrip_work_fail_closed() {
        assert!(validate_secret_value("   ").is_err());
        assert!(validate_secret_value("sk-abc\ndef").is_err());
        assert!(validate_secret_value(&"a".repeat(MAX_API_KEY_LEN + 1)).is_err());
        assert_eq!(
            validate_secret_value("  sk-test-123  ").unwrap(),
            "sk-test-123"
        );

        let vault = MockSecretVault::new();
        let acct = keyring_account_for("custom", "DEEPSEEK_API_KEY");
        assert_eq!(vault.get_secret(&acct).unwrap(), None);
        vault.set_secret(&acct, "sk-deepseek-test").unwrap();
        assert_eq!(
            vault.get_secret(&acct).unwrap().as_deref(),
            Some("sk-deepseek-test")
        );
        assert!(vault.delete_secret(&acct).unwrap());
        assert!(!vault.delete_secret(&acct).unwrap());
        assert_eq!(vault.get_secret(&acct).unwrap(), None);
    }
}
