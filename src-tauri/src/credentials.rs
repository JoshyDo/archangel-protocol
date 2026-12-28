//! Device secrets are sealed with a random key in the native credential store.
//! Never interpret a missing key, corrupt file, or unreadable v2 profile as local mode.
use crate::{
    installation::{AppConfig, Installation, parse_key},
    sharing::{Host, Remote},
};
use anyhow::{Context, Result, bail, ensure};
use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit,
    aead::{Aead, AeadCore, OsRng},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

const FILE: &str = "credentials-v3.bin";
const SERVICE: &str = "de.dorstdigital.archangel-protocol";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub keys: BTreeMap<String, String>,
    pub host: Option<Host>,
    pub remote: Option<Remote>,
    github: Option<String>,
}

pub struct Credentials {
    dir: PathBuf,
    current: Mutex<Config>,
    key: Mutex<Option<(Uuid, ChaCha20Poly1305)>>,
}

fn keychain(id: Uuid, create: bool) -> Result<ChaCha20Poly1305> {
    let entry =
        keyring::Entry::new(SERVICE, &id.to_string()).context("System keychain unavailable")?;
    if create {
        let key = ChaCha20Poly1305::generate_key(&mut OsRng);
        entry
            .set_secret(&key)
            .context("Unlock or set up the system keychain")?;
        ensure!(
            entry.get_secret().ok().as_deref() == Some(key.as_slice()),
            "Could not verify keychain entry"
        );
    }
    let bytes = entry
        .get_secret()
        .context("Unlock the system keychain on the original device")?;
    ChaCha20Poly1305::new_from_slice(&bytes).map_err(|_| anyhow::anyhow!("Invalid keychain entry"))
}

fn unseal(bytes: &[u8], cipher: &ChaCha20Poly1305) -> Result<Config> {
    ensure!(bytes.len() >= 44, "Invalid credential file");
    let plain = cipher
        .decrypt((&bytes[16..28]).into(), &bytes[28..])
        .map_err(|_| anyhow::anyhow!("Cannot open device credentials"))?;
    let config: Config = serde_json::from_slice(&plain).context("Invalid device profile")?;
    ensure!(
        config.host.is_none() || config.remote.is_none(),
        "Conflicting device roles"
    );
    Ok(config)
}

impl Credentials {
    pub fn load(dir: &Path) -> Result<Arc<Self>> {
        let path = dir.join(FILE);
        if !path.try_exists()? {
            ensure!(
                !dir.join("access.bin").try_exists()?,
                "A version 2 device profile exists. Quit version 2 and migrate its credentials before starting, or use a separate data folder."
            );
            return Ok(Self::empty(dir));
        }
        let bytes = fs::read(path)?;
        let id = Uuid::from_slice(bytes.get(..16).context("Invalid credential file")?)?;
        let key = keychain(id, false)?;
        let config = unseal(&bytes, &key)?;
        Ok(Arc::new(Self {
            dir: dir.into(),
            current: Mutex::new(config),
            key: Mutex::new(Some((id, key))),
        }))
    }
    fn empty(dir: &Path) -> Arc<Self> {
        Arc::new(Self {
            dir: dir.into(),
            current: Mutex::default(),
            key: Mutex::default(),
        })
    }
    #[cfg(test)]
    pub(crate) fn fixture(dir: &Path) -> Arc<Self> {
        let c = Self::empty(dir);
        *c.key.lock().unwrap() = Some((
            Uuid::new_v4(),
            ChaCha20Poly1305::new(&ChaCha20Poly1305::generate_key(&mut OsRng)),
        ));
        c
    }
    pub fn read<T>(&self, read: impl FnOnce(&Config) -> T) -> T {
        read(&self.current.lock().unwrap())
    }
    pub fn save<T>(&self, edit: impl FnOnce(&mut Config) -> Result<T>) -> Result<T> {
        let mut current = self.current.lock().unwrap();
        let mut config = current.clone();
        let value = edit(&mut config)?;
        ensure!(
            config.host.is_none() || config.remote.is_none(),
            "Conflicting device roles"
        );
        let mut key = self.key.lock().unwrap();
        if key.is_none() {
            let id = Uuid::new_v4();
            *key = Some((id, keychain(id, true)?));
        }
        let (id, cipher) = key.as_ref().unwrap();
        let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);
        let data = serde_json::to_vec(&config)?;
        let sealed = cipher
            .encrypt(&nonce, data.as_slice())
            .map_err(|_| anyhow::anyhow!("Could not encrypt credentials"))?;
        let mut file = tempfile::NamedTempFile::new_in(&self.dir)?;
        file.write_all(id.as_bytes())?;
        file.write_all(&nonce)?;
        file.write_all(&sealed)?;
        file.as_file().sync_all()?;
        ensure!(
            serde_json::to_vec(&unseal(&fs::read(file.path())?, cipher)?)? == data,
            "Credential verification failed"
        );
        file.persist(self.dir.join(FILE))?;
        *current = config;
        Ok(value)
    }
    pub fn provider(&self, name: &str, raw: &str) -> Result<()> {
        ensure!(matches!(name, "codex" | "claude"), "Unknown provider");
        let key = raw.trim();
        ensure!(
            key.is_empty()
                || key
                    .strip_prefix("sk-")
                    .is_some_and(|s| (15..=500).contains(&s.len())
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))),
            "Check API key"
        );
        self.save(|c| {
            if key.is_empty() {
                c.keys.remove(name);
            } else {
                c.keys.insert(name.into(), key.into());
            }
            Ok(())
        })
    }
    pub fn installation(&self) -> Result<Option<Arc<Installation>>> {
        let file = self.dir.join("github-app.json");
        let pem = self.dir.join("github-app.pem");
        if !file.try_exists()? {
            ensure!(
                !pem.try_exists()?
                    && !self.dir.join("github-app.bin").try_exists()?
                    && self.read(|c| c.github.is_none()),
                "Missing github-app.json. Restore the GitHub App settings first."
            );
            return Ok(None);
        }
        let cfg: AppConfig = serde_json::from_slice(&fs::read(file)?)?;
        if pem.try_exists()? {
            let meta = fs::symlink_metadata(&pem)?;
            ensure!(
                meta.is_file() && meta.len() < 65536,
                "Invalid GitHub App key file"
            );
            let text = fs::read_to_string(&pem)?;
            let app = Installation::new(cfg, Some(&text))?;
            self.save(|c| {
                c.github = Some(text.clone());
                Ok(())
            })?;
            ensure!(
                Self::load(&self.dir)?.read(|c| c.github.as_ref() == Some(&text)),
                "GitHub key import failed"
            );
            ensure!(
                fs::read_to_string(&pem)? == text,
                "Key file changed during import"
            );
            fs::remove_file(pem)?;
            return Ok(Some(Arc::new(app)));
        }
        let app = self.read(|c| Installation::new(cfg, c.github.as_deref()))?;
        Ok(Some(Arc::new(app)))
    }
    /// Optional offline import. The old runtime decrypts its own formats with safeStorage.
    pub fn import(dir: &Path, bytes: &[u8]) -> Result<()> {
        #[derive(Deserialize)]
        struct Export {
            access: Option<Config>,
            github: Option<String>,
        }
        let export: Export = serde_json::from_slice(bytes)
            .map_err(|_| anyhow::anyhow!("Invalid migration input"))?;
        if export.access.is_none() && export.github.is_none() {
            bail!("No credentials to migrate");
        }
        ensure!(
            dir.join("access.bin").try_exists()? == export.access.is_some()
                && dir.join("github-app.bin").try_exists()? == export.github.is_some(),
            "Incomplete migration input"
        );
        if let Some(key) = &export.github {
            parse_key(key)?;
        }
        if dir.join(FILE).try_exists()? {
            // A user with only a legacy App key may already have saved new provider settings.
            ensure!(
                export.access.is_none(),
                "This device profile has already been migrated."
            );
            return Self::load(dir)?.save(|cfg| {
                ensure!(
                    cfg.github.is_none(),
                    "The GitHub App key is already configured."
                );
                cfg.github = export.github;
                Ok(())
            });
        }
        let mut cfg = export.access.unwrap_or_default();
        cfg.github = export.github;
        Self::empty(dir).save(|v| {
            *v = cfg;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_and_failed_edits_keep_the_old_config() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let c = Credentials::fixture(dir.path());
        c.provider("codex", "sk-not-a-real-key-123456")?;
        let bytes = fs::read(dir.path().join(FILE))?;
        assert!(!String::from_utf8_lossy(&bytes).contains("not-a-real-key"));
        let cfg = unseal(&bytes, &c.key.lock().unwrap().as_ref().unwrap().1)?;
        assert!(cfg.keys.contains_key("codex"));
        assert!(c.provider("other", "").is_err());
        assert!(c.provider("codex", "invalid").is_err());
        assert_eq!(fs::read(dir.path().join(FILE))?, bytes);
        c.provider("codex", "")?;
        assert!(c.read(|v| v.keys.is_empty()));
        Ok(())
    }
    #[test]
    fn old_or_incomplete_access_never_falls_back_to_local() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("access.bin"), "old")?;
        assert!(Credentials::load(dir.path()).is_err());
        fs::write(dir.path().join(FILE), [0; 4])?;
        assert!(Credentials::load(dir.path()).is_err());
        assert_eq!(fs::read(dir.path().join("access.bin"))?, b"old");
        Ok(())
    }
    #[test]
    fn migration_rejects_missing_inputs_and_never_replaces_device_settings() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        fs::write(path.join("access.bin"), "old")?;
        assert!(Credentials::import(path, br#"{}"#).is_err());
        fs::write(path.join("github-app.bin"), "old")?;
        assert!(Credentials::import(path, br#"{"access":{"keys":{}}}"#).is_err());
        assert!(Credentials::import(path, br#"{"access":{},"github":"invalid"}"#).is_err());
        assert!(!path.join(FILE).exists());
        fs::remove_file(path.join("github-app.bin"))?;
        fs::write(path.join(FILE), "already configured")?;
        assert!(Credentials::import(path, br#"{"access":{"keys":{}}}"#).is_err());
        assert_eq!(fs::read(path.join(FILE))?, b"already configured");
        Ok(())
    }
}
