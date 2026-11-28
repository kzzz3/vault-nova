use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{Context, Result, anyhow, bail};
use argon2::Argon2;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

const FILE_VERSION: u8 = 1;
const KDF_ALGORITHM: &str = "argon2id";
pub const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
pub const KEY_LEN: usize = 32;
pub const DEFAULT_VAULT_FILE: &str = "vault.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub service: String,
    pub username: String,
    pub password: String,
    pub notes: Option<String>,
    pub updated_at: u64,
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.service.zeroize();
        self.username.zeroize();
        self.password.zeroize();
        if let Some(notes) = &mut self.notes {
            notes.zeroize();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VaultData {
    pub entries: Vec<Entry>,
}

impl VaultData {
    pub fn sort_entries(&mut self) {
        self.entries.sort_by(|left, right| {
            left.service
                .cmp(&right.service)
                .then_with(|| left.username.cmp(&right.username))
        });
    }

    pub fn upsert_entry(
        &mut self,
        service: String,
        username: String,
        password: String,
        notes: Option<String>,
        updated_at: u64,
        original: Option<(String, String)>,
    ) -> bool {
        // Entry identity is (service, username); renaming moves the record instead of duplicating it.
        if let Some((original_service, original_username)) = original {
            let original_service = original_service.trim();
            let original_username = original_username.trim();
            if !(original_service == service && original_username == username) {
                self.entries.retain(|entry| {
                    !(entry.service == original_service && entry.username == original_username)
                });
            }
        }

        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|entry| entry.service == service && entry.username == username)
        {
            existing.password.zeroize();
            existing.password = password;
            if let Some(old_notes) = &mut existing.notes {
                old_notes.zeroize();
            }
            existing.notes = notes;
            existing.updated_at = updated_at;
            false
        } else {
            self.entries.push(Entry {
                service,
                username,
                password,
                notes,
                updated_at,
            });
            true
        }
    }

    pub fn delete_entries(&mut self, service: &str, username: Option<&str>) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| {
            if let Some(username) = username {
                !(entry.service == service && entry.username == username)
            } else {
                entry.service != service
            }
        });
        before.saturating_sub(self.entries.len())
    }
}

pub struct UnlockedVault {
    pub salt: [u8; SALT_LEN],
    pub key: Zeroizing<[u8; KEY_LEN]>,
    pub data: VaultData,
}

#[derive(Debug, Serialize, Deserialize)]
struct VaultFile {
    version: u8,
    kdf: KdfConfig,
    data: EncryptedBlob,
}

#[derive(Debug, Serialize, Deserialize)]
struct KdfConfig {
    algorithm: String,
    salt: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct EncryptedBlob {
    nonce: String,
    ciphertext: String,
}

pub fn create_new(
    path: &Path,
    master_password: &str,
) -> Result<([u8; SALT_LEN], Zeroizing<[u8; KEY_LEN]>)> {
    if path.exists() {
        bail!("vault file already exists at {}", path.display())
    }

    let mut salt = [0u8; SALT_LEN];
    OsRng.fill_bytes(&mut salt);

    let key = derive_key(master_password, &salt)?;
    let data = VaultData::default();
    save_with_key(path, &key, &salt, &data)?;
    Ok((salt, key))
}

pub fn open(path: &Path, master_password: &str) -> Result<UnlockedVault> {
    let (salt, nonce, ciphertext) = read_vault_file(path)?;
    let key = derive_key(master_password, &salt)?;
    let data = decrypt_vault(&key, &nonce, &ciphertext)?;
    Ok(UnlockedVault { salt, key, data })
}

pub fn open_with_key(
    path: &Path,
    expected_salt: &[u8; SALT_LEN],
    key: &[u8; KEY_LEN],
) -> Result<VaultData> {
    let (salt, nonce, ciphertext) = read_vault_file(path)?;
    if &salt != expected_salt {
        bail!("vault salt changed, please unlock again")
    }
    decrypt_vault(key, &nonce, &ciphertext)
}

pub fn save(path: &Path, master_password: &str, salt: &[u8], data: &VaultData) -> Result<()> {
    let salt: [u8; SALT_LEN] = salt
        .try_into()
        .map_err(|_| anyhow!("salt must be {SALT_LEN} bytes"))?;
    let key = derive_key(master_password, &salt)?;
    save_with_key(path, &key, &salt, data)
}

pub fn save_with_key(
    path: &Path,
    key: &[u8; KEY_LEN],
    salt: &[u8; SALT_LEN],
    data: &VaultData,
) -> Result<()> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| anyhow!("failed to create encryption cipher"))?;

    let plaintext =
        Zeroizing::new(serde_json::to_vec(data).context("failed to serialize vault content")?);
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext.as_slice())
        .map_err(|_| anyhow!("failed to encrypt vault data"))?;

    let file = VaultFile {
        version: FILE_VERSION,
        kdf: KdfConfig {
            algorithm: KDF_ALGORITHM.to_string(),
            salt: STANDARD.encode(salt),
        },
        data: EncryptedBlob {
            nonce: STANDARD.encode(nonce),
            ciphertext: STANDARD.encode(ciphertext),
        },
    };

    let serialized = serde_json::to_vec_pretty(&file).context("failed to serialize vault file")?;
    atomic_write(path, &serialized, "vault file")
}

pub fn atomic_write(path: &Path, bytes: &[u8], label: &str) -> Result<()> {
    ensure_parent_dir(path)?;

    let temp_path = temporary_path(path);
    let result = (|| -> Result<()> {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }

        let mut file = options.open(&temp_path).with_context(|| {
            format!(
                "failed to create temporary {label} at {}",
                temp_path.display()
            )
        })?;
        file.write_all(bytes)
            .with_context(|| format!("failed to write temporary {label}"))?;
        file.sync_all()
            .with_context(|| format!("failed to flush temporary {label}"))?;
        drop(file);

        fs::rename(&temp_path, path)
            .with_context(|| format!("failed to install {label} at {}", path.display()))?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

pub fn ensure_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create parent directory {}", parent.display()))?;
    }
    Ok(())
}

pub fn normalize_notes(notes: Option<String>) -> Option<String> {
    notes.and_then(|value| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

pub fn current_timestamp() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is set before Unix epoch")?
        .as_secs())
}

pub fn resolve_default_vault_path() -> PathBuf {
    resolve_vault_path(PathBuf::from(DEFAULT_VAULT_FILE))
}

pub fn resolve_vault_path(default_relative_path: PathBuf) -> PathBuf {
    if default_relative_path.is_absolute() {
        return default_relative_path;
    }

    let cwd_candidate = std::env::current_dir()
        .ok()
        .map(|cwd| cwd.join(&default_relative_path));
    let exe_candidate = std::env::current_exe().ok().and_then(|path| {
        path.parent()
            .map(|parent| parent.join(&default_relative_path))
    });
    let app_data_candidate =
        app_data_dir().map(|dir| dir.join("Vault Nova").join(&default_relative_path));

    if let Some(path) = cwd_candidate.as_ref().filter(|path| path.exists()) {
        return path.clone();
    }

    if let Some(path) = exe_candidate.as_ref().filter(|path| path.exists()) {
        return path.clone();
    }

    if let Some(path) = app_data_candidate {
        return path;
    }

    exe_candidate
        .or(cwd_candidate)
        .unwrap_or(default_relative_path)
}

#[cfg(target_os = "windows")]
fn app_data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

#[cfg(not(target_os = "windows"))]
fn app_data_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
}

fn read_vault_file(path: &Path) -> Result<([u8; SALT_LEN], [u8; NONCE_LEN], Vec<u8>)> {
    let raw = fs::read(path)
        .with_context(|| format!("failed to read vault file at {}", path.display()))?;
    let file: VaultFile = serde_json::from_slice(&raw).context("vault file is not valid JSON")?;

    if file.version != FILE_VERSION {
        bail!("unsupported vault version: {}", file.version)
    }
    if file.kdf.algorithm != KDF_ALGORITHM {
        bail!(
            "unsupported key derivation algorithm: {}",
            file.kdf.algorithm
        )
    }

    let salt_vec = STANDARD
        .decode(file.kdf.salt)
        .context("invalid base64 salt")?;
    let salt: [u8; SALT_LEN] = salt_vec
        .try_into()
        .map_err(|_| anyhow!("vault salt has invalid length"))?;

    let nonce_vec = STANDARD
        .decode(file.data.nonce)
        .context("invalid base64 nonce")?;
    let nonce: [u8; NONCE_LEN] = nonce_vec
        .try_into()
        .map_err(|_| anyhow!("vault nonce has invalid length"))?;

    let ciphertext = STANDARD
        .decode(file.data.ciphertext)
        .context("invalid base64 ciphertext")?;

    Ok((salt, nonce, ciphertext))
}

fn decrypt_vault(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    ciphertext: &[u8],
) -> Result<VaultData> {
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| anyhow!("failed to create encryption cipher"))?;
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(Nonce::from_slice(nonce), ciphertext)
            .map_err(|_| anyhow!("failed to decrypt vault (wrong password or corrupted file)"))?,
    );

    serde_json::from_slice(&plaintext).context("vault content is corrupted")
}

fn temporary_path(path: &Path) -> PathBuf {
    let mut random_bytes = [0u8; 6];
    OsRng.fill_bytes(&mut random_bytes);
    let suffix = random_bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();

    let mut temp = path.to_path_buf();
    let extension = temp
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("vault");
    temp.set_extension(format!("{extension}.tmp-{}-{suffix}", std::process::id()));
    temp
}

fn derive_key(master_password: &str, salt: &[u8; SALT_LEN]) -> Result<Zeroizing<[u8; KEY_LEN]>> {
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    Argon2::default()
        .hash_password_into(master_password.as_bytes(), salt, key.as_mut())
        .map_err(|error| anyhow!("failed to derive encryption key: {error}"))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::{Entry, create_new, open, open_with_key, save, save_with_key};

    #[test]
    fn vault_roundtrip_create_save_open() {
        let dir = tempdir().expect("temp dir should be created");
        let vault_path = dir.path().join("vault.json");

        create_new(&vault_path, "master-pass").expect("vault should be created");

        let mut unlocked = open(&vault_path, "master-pass").expect("vault should open");
        assert!(unlocked.data.entries.is_empty());

        unlocked.data.entries.push(Entry {
            service: "github".to_string(),
            username: "alice".to_string(),
            password: "secret-123".to_string(),
            notes: Some("2fa enabled".to_string()),
            updated_at: 1,
        });

        save(&vault_path, "master-pass", &unlocked.salt, &unlocked.data)
            .expect("vault should save");

        let unlocked_again = open(&vault_path, "master-pass").expect("vault should reopen");
        assert_eq!(unlocked_again.data.entries.len(), 1);
        assert_eq!(unlocked_again.data.entries[0].service, "github");
        assert_eq!(unlocked_again.data.entries[0].username, "alice");
    }

    #[test]
    fn key_cached_save_and_open_roundtrip() {
        let dir = tempdir().expect("temp dir should be created");
        let vault_path = dir.path().join("vault.json");

        let (salt, key) = create_new(&vault_path, "master-pass").expect("vault should be created");
        let mut data = open_with_key(&vault_path, &salt, &key).expect("open_with_key should work");
        data.upsert_entry(
            "gitlab".to_string(),
            "bob".to_string(),
            "pw-1".to_string(),
            None,
            10,
            None,
        );
        save_with_key(&vault_path, &key, &salt, &data).expect("save_with_key should work");

        let reopened = open_with_key(&vault_path, &salt, &key).expect("reopen should work");
        assert_eq!(reopened.entries.len(), 1);
        assert_eq!(reopened.entries[0].password, "pw-1");
    }

    #[test]
    fn open_fails_with_wrong_password() {
        let dir = tempdir().expect("temp dir should be created");
        let vault_path = dir.path().join("vault.json");

        create_new(&vault_path, "master-pass").expect("vault should be created");
        assert!(open(&vault_path, "wrong-pass").is_err());
    }

    #[test]
    fn open_fails_for_corrupted_file() {
        let dir = tempdir().expect("temp dir should be created");
        let vault_path = dir.path().join("vault.json");

        fs::write(&vault_path, b"not-json").expect("corrupted file should be written");
        assert!(open(&vault_path, "master-pass").is_err());
    }
}
