use crate::{
    http, now,
    process::{Tools, exec},
};
use anyhow::{Context, Result, bail, ensure};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    process::Command,
    sync::{Mutex, RwLock},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub app_id: u64,
    pub owner: String,
    pub owner_id: u64,
}
#[derive(Default)]
struct Token {
    value: String,
    expires: i64,
}
pub struct Installation {
    cfg: AppConfig,
    key: Option<EncodingKey>,
    cached: Mutex<Token>,
    status: Mutex<String>,
    personal: RwLock<Option<Personal>>,
}

// Pin the confirmed account to both Git and gh, even if the user later runs gh auth switch.
pub(crate) struct Personal {
    login: String,
    token: String,
}

impl Personal {
    fn gh(tools: &Tools) -> Result<Command> {
        let mut gh = tools.command("gh")?;
        gh.env_remove("GH_TOKEN")
            .env_remove("GITHUB_TOKEN")
            .env("GH_PROMPT_DISABLED", "1");
        Ok(gh)
    }

    fn login(mut gh: Command) -> Result<String> {
        let login = exec(
            gh.args(["api", "--hostname", "github.com", "user", "--jq", ".login"]),
            "",
            20,
        )
        .map_err(|_| {
            anyhow::anyhow!("Could not verify the active account. Sign in with gh auth login.")
        })?;
        let login = login.trim();
        ensure!(
            !login.is_empty()
                && login
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
            "Expected a personal GitHub account"
        );
        Ok(login.into())
    }

    pub fn preview(tools: &Tools) -> Result<String> {
        Self::login(Self::gh(tools)?)
    }

    pub fn confirmed(tools: &Tools, expected: &str) -> Result<Self> {
        let mut gh = Self::gh(tools)?;
        let token = exec(
            gh.args(["auth", "token", "--hostname", "github.com"]),
            "",
            15,
        )
        .map_err(|_| anyhow::anyhow!("Sign in with gh auth login first."))?;
        let token = token.trim();
        ensure!(
            !token.is_empty() && !token.contains(char::is_whitespace),
            "Invalid GitHub credential"
        );
        let mut check = Self::gh(tools)?;
        check.env("GH_TOKEN", token);
        let login = Self::login(check)?;
        ensure!(
            login == expected,
            "The active GitHub account changed. Please confirm again."
        );
        Ok(Self {
            login,
            token: token.into(),
        })
    }
}

pub fn parse_key(pem: &str) -> Result<EncodingKey> {
    EncodingKey::from_rsa_pem(pem.as_bytes()).context("Invalid GitHub App private key")
}
impl Installation {
    pub fn new(cfg: AppConfig, pem: Option<&str>) -> Result<Self> {
        ensure!(
            cfg.app_id > 0
                && cfg.owner_id > 0
                && !cfg.owner.is_empty()
                && cfg
                    .owner
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
            "Invalid GitHub App configuration"
        );
        let key = pem.map(parse_key).transpose()?;
        let status = if key.is_some() {
            "Connecting"
        } else {
            "GitHub App key required. Import the key before starting."
        };
        Ok(Self {
            cfg,
            key,
            cached: Mutex::default(),
            status: Mutex::new(status.into()),
            personal: RwLock::default(),
        })
    }
    pub fn matches(&self, repo: &str) -> bool {
        self.personal.read().unwrap().is_none() && self.in_scope(repo)
    }
    fn in_scope(&self, repo: &str) -> bool {
        repo.split_once('/')
            .is_some_and(|(o, _)| o.eq_ignore_ascii_case(&self.cfg.owner))
    }
    pub fn personal_login(&self) -> Option<String> {
        self.personal
            .read()
            .unwrap()
            .as_ref()
            .map(|p| p.login.clone())
    }
    pub(crate) fn set_personal(&self, account: Option<Personal>) {
        *self.personal.write().unwrap() = account;
    }
    pub fn status(&self) -> String {
        format!("{} · {}", self.cfg.owner, self.status.lock().unwrap())
    }
    pub fn available(&self) -> bool {
        self.key.is_some()
    }
    fn verify(&self, v: &Value) -> Result<u64> {
        ensure!(
            v["account"]["id"] == self.cfg.owner_id
                && v["app_id"] == self.cfg.app_id
                && v["suspended_at"].is_null(),
            "Unexpected or suspended GitHub installation"
        );
        v["id"]
            .as_u64()
            .filter(|n| *n > 0)
            .context("Invalid GitHub installation ID")
    }
    fn renew(&self) -> Result<Token> {
        let key = self
            .key
            .as_ref()
            .context("GitHub App key required. Import the key before starting.")?;
        let time = now() / 1000;
        let jwt = encode(
            &Header::new(Algorithm::RS256),
            &json!({"iat":time-60,"exp":time+540,"iss":self.cfg.app_id}),
            key,
        )
        .context("GitHub App signing failed")?;
        let client = http(15)?;
        let request = |path: String, post: bool| -> Result<Value> {
            let url = format!("https://api.github.com{path}");
            let res = if post {
                client.post(&url)
            } else {
                client.get(&url)
            }
            .bearer_auth(&jwt)
            .send()
            .context("GitHub App not reachable")?;
            if !post && res.status() == 404 {
                bail!("Waiting for organization installation");
            }
            ensure!(
                res.status().is_success(),
                "GitHub App authentication failed ({})",
                res.status()
            );
            Ok(res.json()?)
        };
        let i = self.verify(&request(
            format!("/orgs/{}/installation", self.cfg.owner),
            false,
        )?)?;
        let v = request(format!("/app/installations/{i}/access_tokens"), true)?;
        let expires = time::OffsetDateTime::parse(
            v["expires_at"]
                .as_str()
                .context("Missing expiration date")?,
            &time::format_description::well_known::Rfc3339,
        )?
        .unix_timestamp()
            * 1000;
        let value = v["token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("Invalid installation token")?
            .to_owned();
        ensure!(expires > now() + 60_000, "Expired installation token");
        Ok(Token { value, expires })
    }
    pub fn apply(&self, repo: &str, cmd: &mut Command) -> Result<()> {
        if let Some(personal) = self.personal.read().unwrap().as_ref() {
            cmd.env("GH_TOKEN", &personal.token)
                .env_remove("GITHUB_TOKEN");
            return Ok(());
        }
        if !self.in_scope(repo) {
            return Ok(());
        }
        let mut t = self.cached.lock().unwrap();
        if now() >= t.expires - 60_000 {
            match self.renew() {
                Ok(token) => {
                    *t = token;
                    *self.status.lock().unwrap() = "Connected".into();
                }
                Err(e) => {
                    *self.status.lock().unwrap() = e.to_string();
                    return Err(e);
                }
            }
        }
        cmd.env("GH_HOST", "github.com")
            .env("GH_TOKEN", &t.value)
            .env_remove("GITHUB_TOKEN");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn personal_session_is_explicit_and_uses_the_same_account_for_git_and_gh() -> Result<()> {
        let app = Installation::new(
            AppConfig {
                app_id: 8,
                owner: "Example".into(),
                owner_id: 7,
            },
            None,
        )?;
        assert!(app.matches("example/test"));
        app.set_personal(Some(Personal {
            login: "demo".into(),
            token: "fixture".into(),
        }));
        assert_eq!(app.personal_login().as_deref(), Some("demo"));
        assert!(!app.matches("example/test"));
        for (program, repo) in [("gh", "example/test"), ("git", "fork/test")] {
            let mut cmd = Command::new(program);
            app.apply(repo, &mut cmd)?;
            assert!(
                cmd.get_envs()
                    .any(|(k, v)| k == "GH_TOKEN" && v == Some("fixture".as_ref()))
            );
        }
        app.set_personal(None);
        assert!(app.matches("example/test"));
        assert!(app.apply("example/test", &mut Command::new("gh")).is_err());
        Ok(())
    }

    #[test]
    fn pending_app_is_never_personal() {
        let app = Installation::new(
            AppConfig {
                app_id: 8,
                owner: "Example".into(),
                owner_id: 7,
            },
            None,
        )
        .unwrap();
        assert!(app.matches("example/test"));
        assert!(!app.matches("example2/test"));
        assert!(app.apply("example/test", &mut Command::new("gh")).is_err());
        assert!(
            app.verify(&json!({"app_id":8,"account":{"id":70},"id":4}))
                .is_err()
        );
        assert!(
            app.verify(&json!({"app_id":8,"account":{"id":7},"id":4,"suspended_at":"yesterday"}))
                .is_err()
        );
        assert_eq!(
            app.verify(&json!({"app_id":8,"account":{"id":7},"id":4}))
                .unwrap(),
            4
        );
    }
}
