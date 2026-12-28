use crate::{
    agent::isolated,
    process::{Tools, exec},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

fn cached(path: &Path) -> Value {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
fn valid(id: &str) -> bool {
    (1..=120).contains(&id.len())
        && id
            .bytes()
            .enumerate()
            .all(|(i, c)| c.is_ascii_alphanumeric() || c == b'_' || (i > 0 && b".+:-".contains(&c)))
}
fn opencode_model(m: &&str) -> bool {
    m.split_once('/')
        .is_some_and(|(p, id)| valid(p) && !id.is_empty() && !id.contains(char::is_whitespace))
}
fn codex(raw: &Value) -> (Vec<String>, Vec<String>) {
    let (mut models, mut api) = (Vec::new(), Vec::new());
    for m in raw["models"].as_array().into_iter().flatten() {
        if m["visibility"] == "hide" {
            continue;
        }
        if let Some(id) = m["slug"].as_str().filter(|x| valid(x)) {
            models.push(id.into());
            if m["supported_in_api"] != false {
                api.push(id.into());
            }
        }
    }
    (models, api)
}
fn codex_inventory(tools: &Tools, home: &Path) -> (Vec<String>, Vec<String>) {
    if let Ok(mut cmd) = isolated(tools, "codex", None)
        && let Ok(text) = exec(cmd.args(["debug", "models"]), "", 15)
        && let Ok(raw) = serde_json::from_str(&text)
    {
        let result = codex(&raw);
        if !result.0.is_empty() {
            return result;
        }
    }
    let read = |dir: PathBuf| codex(&cached(&dir.join("models_cache.json")));
    let shared = read(home.join(".codex"));
    let (a, b) = (
        read(tools.data.join("codex")).0,
        read(tools.data.join("codex-api")).1,
    );
    (
        if a.is_empty() { shared.0 } else { a },
        if b.is_empty() { shared.1 } else { b },
    )
}
fn claude(dir: &Path) -> Vec<String> {
    let latest = fs::read_dir(dir.join("cache/model-catalog"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|x| x.path())
        .filter(|p| p.extension().is_some_and(|s| s == "json"))
        .map(|p| cached(&p))
        .filter(|v| v["catalog"]["surface"] == "cc" && v["catalog"]["config"]["models"].is_array())
        .max_by_key(|v| {
            (
                v["fetchedAt"].as_u64(),
                v["fetchedAt"].as_str().unwrap_or("").to_string(),
            )
        })
        .unwrap_or_default();
    latest["catalog"]["config"]["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str().filter(|x| valid(x)).map(String::from))
        .collect()
}
fn status(tools: &Tools, provider: &str) -> &'static str {
    let Ok(mut cmd) = isolated(tools, provider, None) else {
        return "CLI missing";
    };
    let claude = provider == "claude";
    let args = if claude {
        &["auth", "status", "--json"][..]
    } else {
        &["login", "status"]
    };
    match exec(cmd.args(args), "", 15) {
        Ok(text)
            if !claude
                || serde_json::from_str::<Value>(&text).is_ok_and(|v| v["loggedIn"] == true) =>
        {
            "Signed in"
        }
        _ => "Signed out",
    }
}

pub struct Catalog {
    pub tools: Tools,
    busy: AtomicBool,
    view: Mutex<Value>,
}

impl Catalog {
    pub fn new(tools: Tools) -> Arc<Self> {
        Arc::new(Self {
            tools,
            busy: AtomicBool::new(false),
            view: Mutex::new(json!({
                "system":{},"models":[],"codex":[],"codexApi":[],"claude":[],"claudeApi":[],"providers":{"api":[]}
            })),
        })
    }
    pub fn snapshot(&self) -> Value {
        self.view.lock().unwrap().clone()
    }
    pub fn refresh(self: &Arc<Self>) {
        if self.busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let cat = self.clone();
        thread::spawn(move || {
            let tools = &cat.tools;
            let home = env::home_dir().unwrap_or_default();
            let mut sys = json!({});
            for name in ["git", "gh", "opencode", "claude", "codex"] {
                sys[name] = json!(if tools.find(name).is_some() {
                    "ok"
                } else {
                    "missing"
                });
            }
            {
                let mut v = cat.view.lock().unwrap();
                v["system"] = sys.clone();
                v["claude"] = json!(claude(
                    &env::var_os("CLAUDE_CONFIG_DIR")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| home.join(".claude"))
                ));
                v["claudeApi"] = json!(claude(&tools.data.join("claude-api")));
            }
            thread::scope(|s| {
                s.spawn(|| {
                    if sys["gh"] == "ok"
                        && tools
                            .command("gh")
                            .and_then(|mut c| {
                                exec(
                                    c.args([
                                        "auth",
                                        "status",
                                        "--active",
                                        "--hostname",
                                        "github.com",
                                    ]),
                                    "",
                                    15,
                                )
                            })
                            .is_err()
                    {
                        cat.view.lock().unwrap()["system"]["gh"] = json!("not signed in");
                    }
                });
                for p in ["claude", "codex"] {
                    let view = &cat.view;
                    s.spawn(move || {
                        let result = status(tools, p);
                        view.lock().unwrap()["providers"][p] = json!(result);
                    });
                }
                s.spawn(|| {
                    let (models, api) = codex_inventory(tools, &home);
                    let mut view = cat.view.lock().unwrap();
                    view["codex"] = json!(models);
                    view["codexApi"] = json!(api);
                });
                if let Ok(mut cmd) = isolated(tools, "opencode", None)
                    && let Ok(out) = exec(cmd.arg("models"), "", 60)
                {
                    let models = out
                        .lines()
                        .map(str::trim)
                        .filter(opencode_model)
                        .collect::<Vec<_>>();
                    cat.view.lock().unwrap()["models"] = json!(models);
                }
            });
            cat.busy.store(false, Ordering::Release);
        });
    }
    pub fn login(&self, p: &str) -> Result<()> {
        let args = match p {
            "claude" => &["auth", "login", "--claudeai"][..],
            "codex" => &["login"],
            _ => bail!("Unknown provider"),
        };
        let mut cmd = isolated(&self.tools, p, None).context("CLI missing. See Tools.")?;
        ensure!(
            exec(cmd.args(args), "", 180).is_ok(),
            "Sign-in failed or was canceled"
        );
        let result = status(&self.tools, p);
        self.view.lock().unwrap()["providers"][p] = json!(result);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn models_filter_hidden_invalid_and_subscription_only() {
        let raw = json!({"models":[{"slug":"gpt-1"},{"slug":"gpt-2","supported_in_api":false},{"slug":"gpt-3","visibility":"hide"},{"slug":"--arg"},{"slug":"bad name"}]});
        let (all, api) = codex(&raw);
        assert_eq!(all, ["gpt-1", "gpt-2"]);
        assert_eq!(api, ["gpt-1"]);
    }
    #[test]
    fn newest_cli_catalog_wins() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("cache/model-catalog");
        fs::create_dir_all(&dir)?;
        for (n, surface) in [(9, "cc"), (10, "cc"), (11, "other")] {
            fs::write(dir.join(format!("{n}.json")),json!({"fetchedAt":n,"catalog":{"surface":surface,"config":{"models":[{"id":format!("claude-{n}")}]}}}).to_string())?;
        }
        assert_eq!(claude(tmp.path()), ["claude-10"]);
        Ok(())
    }
}
