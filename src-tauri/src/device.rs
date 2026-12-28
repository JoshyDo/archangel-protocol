use crate::{
    agent::Cli,
    budget::Budget,
    catalog::Catalog,
    credentials::Credentials,
    engine::Engine,
    github::GithubClient,
    installation::Personal,
    private_dir,
    process::Tools,
    service::{Service, text},
    sharing::{Host, Remote, Sharing},
    store::Store,
    workspace::Git,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    env,
    fs::File,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub fn directory() -> Result<PathBuf> {
    let path = if let Some(dir) = env::var_os("TAKTGEBER_DATA") {
        PathBuf::from(dir)
    } else {
        env::home_dir()
            .context("Home directory unavailable")?
            .join(".taktgeber")
    };
    ensure!(
        path.is_absolute(),
        "TAKTGEBER_DATA must be an absolute path"
    );
    private_dir(&path)?;
    Ok(path.canonicalize()?)
}

pub fn lock(dir: &Path) -> Result<File> {
    let lock = File::options()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(dir.join("archangel.lock"))?;
    lock.try_lock()
        .context("Another Archangel Protocol process is using this data directory.")?;
    Ok(lock)
}

pub struct Device {
    _lock: File,
    credentials: Arc<Credentials>,
    pub service: Option<Arc<Service>>,
    pub budget: Arc<Budget>,
    sharing: Mutex<Option<Sharing>>,
    account_action: Mutex<()>,
    restarting: AtomicBool,
}

impl Device {
    pub fn open(dir: &Path) -> Result<Arc<Self>> {
        let lock = lock(dir)?;
        let credentials = Credentials::load(dir)?;
        Self::from_config(dir, lock, credentials)
    }
    fn from_config(dir: &Path, lock: File, credentials: Arc<Credentials>) -> Result<Arc<Self>> {
        let budget = Arc::new(Budget::default());
        let mut sharing = None;
        // Decide the role before opening SQLite, GitHub credentials or any local CLI.
        let service = if credentials.read(|c| c.remote.is_some()) {
            None
        } else {
            let app = credentials.installation()?;
            let tools = Tools::new(dir);
            let keys = Arc::new(Mutex::new(credentials.read(|c| c.keys.clone())));
            let gh = Arc::new(GithubClient::new(
                tools.clone(),
                app.clone(),
                budget.clone(),
            ));
            let ws = Arc::new(Git::new(tools.clone(), app));
            let agent = Arc::new(Cli::new(tools.clone(), keys.clone())?);
            let engine = Engine::new(Store::open(&dir.join("taktgeber.db"))?, gh, ws, agent, dir)?;
            let svc = Arc::new(Service {
                engine,
                catalog: Catalog::new(tools),
                keys,
            });
            if let Some(host) = credentials.read(|c| c.host.clone()) {
                sharing = Sharing::start(&host, credentials.clone(), svc.clone(), false).ok();
            }
            Some(svc)
        };
        Ok(Arc::new(Self {
            _lock: lock,
            credentials,
            service,
            budget,
            sharing: Mutex::new(sharing),
            account_action: Mutex::new(()),
            restarting: AtomicBool::new(false),
        }))
    }
    pub fn init(&self) -> Result<()> {
        if let Some(s) = &self.service {
            s.catalog.refresh();
            let flows = s.engine.state().db.flows()?;
            for entry in flows {
                if s.engine.gh.configured(&entry.flow.repo) {
                    s.engine.scan(&entry.flow.id)?;
                }
            }
        }
        Ok(())
    }
    pub fn close(&self) {
        self.sharing.lock().unwrap().take();
        if let Some(s) = &self.service {
            s.engine.close();
        }
    }
    pub fn restarting(&self) -> bool {
        self.restarting.load(Ordering::Acquire)
    }
    pub fn running(&self) -> usize {
        self.service
            .as_ref()
            .map_or(0, |s| s.engine.state().running())
    }
    fn idle(&self) -> Result<()> {
        if let Some(s) = &self.service {
            let state = s.engine.state();
            ensure!(
                state.running() == 0
                    && !state.db.flows()?.iter().any(|w| w.flow.on
                        || state.draining(&w.flow.id)
                        || state.db.pending(&w.flow.id).unwrap_or(true)),
                "Stop all local workflows first"
            );
        }
        Ok(())
    }
    fn account(&self, act: &str, b: &Value) -> Result<()> {
        let _action = self
            .account_action
            .try_lock()
            .map_err(|_| anyhow::anyhow!("Sign-in already in progress"))?;
        let credentials = &self.credentials;
        let local = || self.service.as_ref().context("Available only on the host");
        match act {
            "personalSession" => {
                let service = local()?;
                let app = service
                    .engine
                    .gh
                    .installation()
                    .context("No GitHub App configured")?;
                ensure!(
                    credentials.read(|c| c.host.is_none()),
                    "Stop hosting before using a personal GitHub session."
                );
                let account = match b.get("login") {
                    Some(Value::String(login)) if app.personal_login().is_none() => {
                        Some(Personal::confirmed(&service.catalog.tools, login)?)
                    }
                    Some(Value::Null) if app.personal_login().is_some() => None,
                    _ => bail!("Check the current GitHub account in Settings."),
                };
                let mut state = service.engine.state();
                state.switch_identity(account.is_some())?;
                app.set_personal(account);
            }
            "providerKey" => {
                let service = local()?;
                credentials.provider(text(b, "provider")?, text(b, "key")?)?;
                *service.keys.lock().unwrap() = credentials.read(|c| c.keys.clone());
            }
            "providerLogin" => {
                let service = local()?;
                service.catalog.login(text(b, "provider")?)?;
                service.catalog.refresh();
            }
            "enable" => {
                let service = local()?;
                ensure!(
                    service.personal_login().is_none(),
                    "End the personal GitHub session before hosting."
                );
                ensure!(
                    credentials.read(|c| c.host.is_none()),
                    "Disconnect the current session first"
                );
                let host = Host::register(b)?;
                let sharing = Sharing::start(&host, credentials.clone(), service.clone(), true)?;
                credentials.save(|c| {
                    c.host = Some(host);
                    Ok(())
                })?;
                *self.sharing.lock().unwrap() = Some(sharing);
            }
            "join" => {
                ensure!(credentials.read(|c| c.host.is_none()), "Stop hosting first");
                self.idle()?;
                let remote = Remote::connect(text(b, "url")?)?;
                self.idle()?;
                credentials.save(|c| {
                    c.remote = Some(remote);
                    Ok(())
                })?;
                if self.service.is_some() {
                    self.restarting.store(true, Ordering::Release);
                }
            }
            "disconnect" => {
                if let Some(remote) = credentials.read(|c| c.remote.clone()) {
                    credentials.save(|c| {
                        c.remote = Some(Remote {
                            url: remote.url.clone(),
                            token: String::new(),
                            email: String::new(),
                        });
                        Ok(())
                    })?;
                    remote.logout();
                } else {
                    credentials.save(|c| {
                        c.host = None;
                        Ok(())
                    })?;
                    self.sharing.lock().unwrap().take();
                }
            }
            "local" => {
                credentials.save(|c| {
                    ensure!(
                        c.remote.as_ref().is_some_and(|r| r.token.is_empty()),
                        "Sign out first"
                    );
                    c.remote = None;
                    Ok(())
                })?;
                self.restarting.store(true, Ordering::Release);
            }
            _ => bail!("Unknown account action"),
        }
        Ok(())
    }
    pub fn call(&self, act: &str, b: &Value) -> Result<Value> {
        ensure!(!self.restarting(), "Restarting the app");
        if act == "personalAccount" {
            let service = self
                .service
                .as_ref()
                .context("Available only on the host")?;
            ensure!(
                service.engine.gh.installation().is_some(),
                "No GitHub App configured"
            );
            return Ok(json!(Personal::preview(&service.catalog.tools)?));
        }
        if matches!(
            act,
            "enable"
                | "join"
                | "disconnect"
                | "local"
                | "providerLogin"
                | "providerKey"
                | "personalSession"
        ) {
            self.account(act, b)?;
            return Ok(Value::Null);
        }
        if let Some(r) = self.credentials.read(|c| c.remote.clone()) {
            return r.call(act, b);
        }
        let service = self.service.as_ref().context("Local host unavailable")?;
        let _control = if act == "state" || act == "detail" || act == "patch" {
            None
        } else {
            Some(
                self.account_action
                    .try_lock()
                    .map_err(|_| anyhow::anyhow!("Finish signing in first"))?,
            )
        };
        ensure!(!self.restarting(), "Restarting the app");
        let mut value = service.call(act, b)?;
        if act == "state" {
            let sharing = self.sharing.lock().unwrap().is_some();
            value["account"]=self.credentials.read(|c|match &c.host{
                None=>json!({"role":"local"}),
                Some(h)=>json!({"role":"host","email":h.owner.email,"url":h.url,
                    "shareError":if sharing{""}else{"Could not start hosting. Check port 47631 and restart the app."}}),
            });
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_out_client_never_starts_local_workers() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let c = Credentials::fixture(dir);
        c.save(|cfg| {
            cfg.remote = Some(Remote {
                url: "https://example.org".into(),
                email: String::new(),
                token: String::new(),
            });
            Ok(())
        })?;
        let dev = Device::from_config(dir, lock(dir)?, c)?;
        assert!(dev.service.is_none() && !dir.join("taktgeber.db").exists());
        assert_eq!(
            dev.call("state", &Value::Null)?["account"]["role"],
            "remote"
        );
        for action in [
            "start",
            "providerKey",
            "setting",
            "personalAccount",
            "personalSession",
        ] {
            assert!(dev.call(action, &Value::Null).is_err());
        }
        dev.call("local", &Value::Null)?;
        assert!(dev.restarting() && !dir.join("taktgeber.db").exists());
        Ok(())
    }
    #[test]
    fn exclusive_profile_and_local_commands() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let dev = Device::from_config(dir, lock(dir)?, Credentials::fixture(dir))?;
        assert!(lock(dir).is_err());
        dev.call(
            "providerKey",
            &json!({"provider":"claude","key":"sk-local-test-1234567890"}),
        )?;
        let state = dev.call("state", &Value::Null)?;
        assert_eq!(state["account"]["role"], "local");
        assert!(
            dev.call("personalSession", &json!({"login":"demo"}))
                .is_err()
        );
        assert!(dev.call("personalAccount", &Value::Null).is_err());
        assert_eq!(state["providers"]["api"], json!(["claude"]));
        assert!(!state.to_string().contains("sk-local-test"));
        assert!(dev.call("bogus", &Value::Null).is_err());
        drop(dev);
        drop(lock(dir)?);
        Ok(())
    }
}
