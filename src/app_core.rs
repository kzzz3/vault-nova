use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::password;
use crate::vault::{self, Entry, KEY_LEN, SALT_LEN, current_timestamp, normalize_notes};

const DEFAULT_SESSION_TTL_SECONDS: u64 = 5 * 60;
const PLAIN_VAULT_FORMAT: &str = "vault-nova-plain-v1";

#[derive(Debug, Serialize)]
struct PlainVaultFile {
    format: String,
    exported_at: u64,
    entries: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
struct PlainVaultImportFile {
    format: Option<String>,
    entries: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum PlainVaultImport {
    File(PlainVaultImportFile),
    Entries(Vec<Entry>),
}

pub struct AppCore {
    vault_path: PathBuf,
    vault_io_lock: Mutex<()>,
    session: Mutex<Option<Session>>,
    session_ttl_seconds: Mutex<u64>,
}

struct Session {
    salt: [u8; SALT_LEN],
    key: Zeroizing<[u8; KEY_LEN]>,
    expires_at_mono: Instant,
    expires_at_wall: u64,
}

impl Session {
    fn new(salt: [u8; SALT_LEN], key: Zeroizing<[u8; KEY_LEN]>, ttl_seconds: u64) -> Result<Self> {
        let now_wall = current_timestamp()?;
        Ok(Self {
            salt,
            key,
            expires_at_mono: Instant::now() + Duration::from_secs(ttl_seconds),
            expires_at_wall: now_wall.saturating_add(ttl_seconds),
        })
    }

    fn remaining_seconds(&self, now_mono: Instant, now_wall: u64) -> Option<u64> {
        if now_mono >= self.expires_at_mono || now_wall >= self.expires_at_wall {
            return None;
        }
        let mono_left = self.expires_at_mono.duration_since(now_mono).as_secs();
        let wall_left = self.expires_at_wall.saturating_sub(now_wall);
        let remaining = mono_left.min(wall_left);
        (remaining > 0).then_some(remaining)
    }

    fn extend(&mut self, ttl_seconds: u64) -> Result<()> {
        let now_wall = current_timestamp()?;
        self.expires_at_mono = Instant::now() + Duration::from_secs(ttl_seconds);
        self.expires_at_wall = now_wall.saturating_add(ttl_seconds);
        Ok(())
    }

    fn clear(mut self) {
        self.salt.zeroize();
        self.key.zeroize();
    }
}

#[derive(Debug, Serialize)]
pub struct AppStatus {
    pub initialized: bool,
    pub unlocked: bool,
    pub expires_in_seconds: Option<u64>,
    pub vault_path: String,
}

impl AppCore {
    pub fn new(vault_path: PathBuf) -> Self {
        Self {
            vault_path,
            vault_io_lock: Mutex::new(()),
            session: Mutex::new(None),
            session_ttl_seconds: Mutex::new(DEFAULT_SESSION_TTL_SECONDS),
        }
    }

    pub fn set_session_timeout_minutes(&self, minutes: u64) -> Result<u64> {
        if !(1..=120).contains(&minutes) {
            bail!("timeout minutes must be between 1 and 120")
        }

        let ttl = minutes * 60;
        {
            let mut guard = self
                .session_ttl_seconds
                .lock()
                .map_err(|_| anyhow!("session ttl lock poisoned"))?;
            *guard = ttl;
        }

        let now_mono = Instant::now();
        let now_wall = current_timestamp()?;
        let mut session_guard = self
            .session
            .lock()
            .map_err(|_| anyhow!("session lock poisoned"))?;

        if let Some(session) = session_guard.as_mut() {
            if session.remaining_seconds(now_mono, now_wall).is_some() {
                session.extend(ttl)?;
            } else if let Some(expired) = session_guard.take() {
                expired.clear();
            }
        }

        Ok(minutes)
    }

    pub fn status(&self) -> Result<AppStatus> {
        let initialized = self.vault_path.exists();
        let now_mono = Instant::now();
        let now_wall = current_timestamp()?;

        let mut guard = self
            .session
            .lock()
            .map_err(|_| anyhow!("session lock poisoned"))?;

        let expires_in_seconds = guard
            .as_ref()
            .and_then(|session| session.remaining_seconds(now_mono, now_wall));

        let unlocked = expires_in_seconds.is_some();
        if !unlocked && let Some(expired) = guard.take() {
            expired.clear();
        }

        Ok(AppStatus {
            initialized,
            unlocked,
            expires_in_seconds,
            vault_path: self.vault_path.display().to_string(),
        })
    }

    pub fn setup(&self, master_password: String, confirm_password: String) -> Result<()> {
        let _io_guard = self
            .vault_io_lock
            .lock()
            .map_err(|_| anyhow!("vault io lock poisoned"))?;

        if self.vault_path.exists() {
            bail!("vault already exists")
        }

        let master_password = Zeroizing::new(master_password);
        let confirm_password = Zeroizing::new(confirm_password);

        if master_password.trim().is_empty() {
            bail!("master password cannot be empty")
        }
        if master_password.as_str() != confirm_password.as_str() {
            bail!("passwords do not match")
        }

        let (salt, key) = vault::create_new(&self.vault_path, master_password.as_str())?;
        self.set_session(salt, key)
    }

    pub fn unlock(&self, master_password: String) -> Result<()> {
        let _io_guard = self
            .vault_io_lock
            .lock()
            .map_err(|_| anyhow!("vault io lock poisoned"))?;

        if !self.vault_path.exists() {
            bail!("vault does not exist")
        }

        let master_password = Zeroizing::new(master_password);
        if master_password.is_empty() {
            bail!("master password cannot be empty")
        }

        let unlocked = vault::open(&self.vault_path, master_password.as_str())
            .context("wrong master password or corrupted vault")?;
        self.set_session(unlocked.salt, unlocked.key)
    }

    pub fn lock(&self) -> Result<()> {
        let mut guard = self
            .session
            .lock()
            .map_err(|_| anyhow!("session lock poisoned"))?;
        if let Some(session) = guard.take() {
            session.clear();
        }
        Ok(())
    }

    pub fn list_entries(&self) -> Result<Vec<Entry>> {
        self.with_session_key(|salt, key| {
            let mut data = vault::open_with_key(&self.vault_path, salt, key)?;
            data.sort_entries();
            Ok(data.entries)
        })
    }

    pub fn upsert_entry(
        &self,
        service: String,
        username: String,
        password_text: String,
        notes: Option<String>,
        original: Option<(String, String)>,
    ) -> Result<()> {
        let service = service.trim().to_string();
        let username = username.trim().to_string();
        let notes = normalize_notes(notes);

        if service.is_empty() || username.is_empty() || password_text.is_empty() {
            bail!("service, username and password are required")
        }

        self.with_session_key(|salt, key| {
            let mut data = vault::open_with_key(&self.vault_path, salt, key)?;
            let updated_at = current_timestamp()?;
            data.upsert_entry(
                service,
                username,
                password_text,
                notes,
                updated_at,
                original,
            );
            vault::save_with_key(&self.vault_path, key, salt, &data)
        })
    }

    pub fn delete_entry(&self, service: String, username: Option<String>) -> Result<usize> {
        let service = service.trim().to_string();
        if service.is_empty() {
            bail!("service is required")
        }
        let username = username
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());

        self.with_session_key(|salt, key| {
            let mut data = vault::open_with_key(&self.vault_path, salt, key)?;
            let removed = data.delete_entries(&service, username.as_deref());
            if removed == 0 {
                bail!("no matching entry found")
            }

            vault::save_with_key(&self.vault_path, key, salt, &data)?;
            Ok(removed)
        })
    }

    pub fn generate_password(
        &self,
        length: usize,
        include_numbers: bool,
        include_symbols: bool,
    ) -> Result<String> {
        self.touch_session()?;
        password::generate_password(length, include_numbers, include_symbols)
    }

    pub fn export_plain_json(&self, path: PathBuf) -> Result<(PathBuf, usize)> {
        let resolved_path = self.resolve_transfer_path(&path);

        let entries_len = self.with_session_key(|salt, key| {
            let mut data = vault::open_with_key(&self.vault_path, salt, key)?;
            data.sort_entries();

            let plain = PlainVaultFile {
                format: PLAIN_VAULT_FORMAT.to_string(),
                exported_at: current_timestamp()?,
                entries: data.entries,
            };

            let serialized = Zeroizing::new(
                serde_json::to_vec_pretty(&plain)
                    .context("failed to serialize plain vault file")?,
            );
            vault::atomic_write(&resolved_path, &serialized, "exported vault").with_context(
                || {
                    format!(
                        "failed to write exported vault at {}",
                        resolved_path.display()
                    )
                },
            )?;

            Ok(plain.entries.len())
        })?;

        Ok((resolved_path, entries_len))
    }

    pub fn import_plain_json(&self, path: PathBuf) -> Result<(PathBuf, usize)> {
        let resolved_path = self.resolve_transfer_path(&path);
        let raw = Zeroizing::new(fs::read(&resolved_path).with_context(|| {
            format!("failed to read import file at {}", resolved_path.display())
        })?);
        let content = strip_utf8_bom(&raw);

        let imported = serde_json::from_slice::<PlainVaultImport>(content)
            .context("plain vault JSON format is invalid")?;

        let entries = match imported {
            PlainVaultImport::File(file) => {
                if let Some(format) = file.format.as_deref()
                    && format != PLAIN_VAULT_FORMAT
                {
                    bail!(
                        "unsupported plain vault format '{format}', expected '{PLAIN_VAULT_FORMAT}'"
                    )
                }
                file.entries
            }
            PlainVaultImport::Entries(entries) => entries,
        };

        let normalized_entries = normalize_import_entries(entries)?;
        let imported_len = normalized_entries.len();

        self.with_session_key(|salt, key| {
            let mut data = vault::open_with_key(&self.vault_path, salt, key)?;
            data.entries = normalized_entries;
            vault::save_with_key(&self.vault_path, key, salt, &data)
        })?;

        Ok((resolved_path, imported_len))
    }

    fn set_session(&self, salt: [u8; SALT_LEN], key: Zeroizing<[u8; KEY_LEN]>) -> Result<()> {
        let ttl = self.session_ttl_seconds()?;
        let next = Session::new(salt, key, ttl)?;
        let mut guard = self
            .session
            .lock()
            .map_err(|_| anyhow!("session lock poisoned"))?;

        if let Some(old_session) = guard.take() {
            old_session.clear();
        }
        *guard = Some(next);
        Ok(())
    }

    fn touch_session(&self) -> Result<()> {
        let _ = self.extract_session_key()?;
        Ok(())
    }

    fn extract_session_key(&self) -> Result<([u8; SALT_LEN], Zeroizing<[u8; KEY_LEN]>)> {
        let now_mono = Instant::now();
        let now_wall = current_timestamp()?;
        let mut guard = self
            .session
            .lock()
            .map_err(|_| anyhow!("session lock poisoned"))?;

        let session = guard
            .as_mut()
            .ok_or_else(|| anyhow!("vault is locked, please unlock first"))?;

        if session.remaining_seconds(now_mono, now_wall).is_none() {
            if let Some(expired) = guard.take() {
                expired.clear();
            }
            bail!("session expired, please unlock again")
        }

        let ttl = self.session_ttl_seconds()?;
        session.extend(ttl)?;
        Ok((session.salt, session.key.clone()))
    }

    fn with_session_key<T>(
        &self,
        f: impl FnOnce(&[u8; SALT_LEN], &[u8; KEY_LEN]) -> Result<T>,
    ) -> Result<T> {
        let _io_guard = self
            .vault_io_lock
            .lock()
            .map_err(|_| anyhow!("vault io lock poisoned"))?;
        let (salt, key) = self.extract_session_key()?;
        f(&salt, &key)
    }

    fn resolve_transfer_path(&self, path: &Path) -> PathBuf {
        if path.is_absolute() {
            return path.to_path_buf();
        }

        match self.vault_path.parent() {
            Some(parent) => parent.join(path),
            None => PathBuf::from(path),
        }
    }

    fn session_ttl_seconds(&self) -> Result<u64> {
        let guard = self
            .session_ttl_seconds
            .lock()
            .map_err(|_| anyhow!("session ttl lock poisoned"))?;
        Ok(*guard)
    }
}

fn strip_utf8_bom(raw: &[u8]) -> &[u8] {
    raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw)
}

fn normalize_import_entries(entries: Vec<Entry>) -> Result<Vec<Entry>> {
    let now = current_timestamp()?;
    let mut deduped = BTreeMap::<(String, String), Entry>::new();

    for mut entry in entries {
        entry.service = entry.service.trim().to_string();
        entry.username = entry.username.trim().to_string();

        if entry.service.is_empty() || entry.username.is_empty() || entry.password.is_empty() {
            bail!("imported entries must include non-empty service, username and password")
        }

        entry.notes = normalize_notes(entry.notes.take());
        if entry.updated_at == 0 {
            entry.updated_at = now;
        }

        deduped.insert((entry.service.clone(), entry.username.clone()), entry);
    }

    Ok(deduped.into_values().collect())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use tempfile::tempdir;

    use super::AppCore;

    fn vault_path() -> (tempfile::TempDir, PathBuf) {
        let dir = tempdir().expect("temp dir should be created");
        let path = dir.path().join("vault.json");
        (dir, path)
    }

    #[test]
    fn setup_unlock_and_status_flow() {
        let (_dir, path) = vault_path();
        let app = AppCore::new(path);

        let initial = app.status().expect("status should load");
        assert!(!initial.initialized);
        assert!(!initial.unlocked);

        app.setup("master-pass".to_string(), "master-pass".to_string())
            .expect("setup should work");

        let after_setup = app.status().expect("status should load");
        assert!(after_setup.initialized);
        assert!(after_setup.unlocked);

        app.lock().expect("lock should work");
        let locked = app.status().expect("status should load");
        assert!(!locked.unlocked);

        app.unlock("master-pass".to_string())
            .expect("unlock should work");
        let unlocked = app.status().expect("status should load");
        assert!(unlocked.unlocked);
    }

    #[test]
    fn entry_crud_rename_and_notes_normalization() {
        let (_dir, path) = vault_path();
        let app = AppCore::new(path);
        app.setup("master-pass".to_string(), "master-pass".to_string())
            .expect("setup should work");

        app.upsert_entry(
            " github ".to_string(),
            " alice ".to_string(),
            "secret".to_string(),
            Some("   ".to_string()),
            None,
        )
        .expect("upsert should work");

        let entries = app.list_entries().expect("list should work");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].service, "github");
        assert_eq!(entries[0].username, "alice");
        assert_eq!(entries[0].notes, None);

        // Rename moves the entry rather than duplicating it.
        app.upsert_entry(
            "github::work".to_string(),
            "alice@corp".to_string(),
            "secret-2".to_string(),
            Some(" with otp ".to_string()),
            Some(("github".to_string(), "alice".to_string())),
        )
        .expect("rename should work");

        let renamed = app.list_entries().expect("list should work");
        assert_eq!(renamed.len(), 1);
        assert_eq!(renamed[0].service, "github::work");
        assert_eq!(renamed[0].username, "alice@corp");
        assert_eq!(renamed[0].notes.as_deref(), Some("with otp"));

        app.lock().expect("lock should work");
        assert!(app.list_entries().is_err());

        app.unlock("master-pass".to_string())
            .expect("unlock should work");
        let removed = app
            .delete_entry("github::work".to_string(), Some(" alice@corp ".to_string()))
            .expect("delete should work");
        assert_eq!(removed, 1);
    }

    #[test]
    fn timeout_update_does_not_resurrect_expired_session() {
        let (_dir, path) = vault_path();
        let app = AppCore::new(path);
        app.setup("master-pass".to_string(), "master-pass".to_string())
            .expect("setup should work");

        {
            let mut guard = app.session.lock().expect("session lock should succeed");
            let session = guard.as_mut().expect("session should exist");
            session.expires_at_mono = Instant::now() - Duration::from_secs(1);
        }

        app.set_session_timeout_minutes(10)
            .expect("timeout update should succeed");
        let status = app.status().expect("status should load");
        assert!(!status.unlocked);
    }

    #[test]
    fn unlock_fails_for_wrong_password() {
        let (_dir, path) = vault_path();
        let app = AppCore::new(path);
        app.setup("master-pass".to_string(), "master-pass".to_string())
            .expect("setup should work");
        app.lock().expect("lock should work");

        assert!(app.unlock("wrong-pass".to_string()).is_err());
    }

    #[test]
    fn export_and_import_plain_json_with_bom_work() {
        let (dir, path) = vault_path();
        let app = AppCore::new(path);
        app.setup("master-pass".to_string(), "master-pass".to_string())
            .expect("setup should work");

        app.upsert_entry(
            "github".to_string(),
            "alice".to_string(),
            "secret-1".to_string(),
            Some("otp".to_string()),
            None,
        )
        .expect("upsert should work");

        let export_rel = PathBuf::from("backup/plain-vault.json");
        let (exported_path, exported_count) = app
            .export_plain_json(export_rel)
            .expect("plain export should work");
        assert_eq!(exported_count, 1);

        let exported_raw =
            fs::read_to_string(&exported_path).expect("export file should be readable");
        assert!(exported_raw.contains("vault-nova-plain-v1"));
        assert!(exported_raw.contains("secret-1"));

        let import_path = dir.path().join("import.json");
        let bom_payload = "\u{feff}{\n  \"format\": \"vault-nova-plain-v1\",\n  \"exported_at\": 1,\n  \"entries\": [\n    {\n      \"service\": \" gitlab \",\n      \"username\": \" bob \",\n      \"password\": \"secret-2\",\n      \"notes\": \" from import \",\n      \"updated_at\": 0\n    }\n  ]\n}";
        fs::write(&import_path, bom_payload).expect("import file should be written");

        let (_imported_path, imported_count) = app
            .import_plain_json(import_path)
            .expect("plain import should work");
        assert_eq!(imported_count, 1);

        let entries = app.list_entries().expect("list should work after import");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].service, "gitlab");
        assert_eq!(entries[0].username, "bob");
        assert_eq!(entries[0].password, "secret-2");
        assert_eq!(entries[0].notes.as_deref(), Some("from import"));
        assert!(entries[0].updated_at > 0);
    }
}
