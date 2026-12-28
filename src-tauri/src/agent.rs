use crate::{
    Fault,
    model::{Limits, Step},
    private_dir,
    process::{self, Cancel, Deadline, Tools},
    shorten,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
    time::Duration,
};

pub type Keys = Arc<Mutex<BTreeMap<String, String>>>;
pub struct Request<'a> {
    pub step: &'a Step,
    pub prompt: &'a str,
    pub dir: &'a Path,
    pub limits: &'a Limits,
    pub write: bool,
}
#[derive(Default, Debug)]
pub struct Usage {
    pub tokens: i64,
    pub cached: i64,
    pub usd: Option<f64>,
}
pub enum Beat<'a> {
    Started(u32),
    Progress(Option<&'a str>, &'a Usage),
}
pub trait Agent: Send + Sync {
    fn run(
        &self,
        r: Request,
        cancel: &Cancel,
        beat: &mut dyn FnMut(Beat) -> Result<()>,
    ) -> Result<Value>;
}
pub struct Cli {
    pub tools: Tools,
    pub keys: Keys,
}

fn schema(write: bool) -> Value {
    fn object(properties: Value) -> Value {
        let keys = properties.as_object().unwrap().keys().collect::<Vec<_>>();
        json!({"type":"object","additionalProperties":false,"required":keys,"properties":properties})
    }
    let text = json!({"type":"string"});
    let list = |properties| json!({"type":"array","items":object(properties)});
    let checks = |states: &[&str]| list(json!({"id":text,"status":{"enum":states},"note":text}));
    if write {
        object(
            json!({"status":{"enum":["done","human"]},"title":text,"summary":text,"addressed":checks(&["fixed","rejected"])}),
        )
    } else {
        object(
            json!({"verdict":{"enum":["approve","changes","human"]},"summary":text,
            "findings":list(json!({"severity":{"enum":["blocker","minor"]},"file":text,"line":{"type":["integer","null"]},"text":text})),
            "rules":checks(&["ok","violated","n/a"]),"bot":checks(&["fixed","false","valid"])}),
        )
    }
}

pub fn isolated(tools: &Tools, cli: &str, key: Option<&str>) -> Result<Command> {
    let mut cmd = tools.command(cli)?;
    for (name, _) in env::vars_os() {
        let k = name.to_string_lossy().to_ascii_uppercase();
        if [
            "OPENCODE",
            "CLAUDE",
            "ANTHROPIC_",
            "OPENAI_",
            "CODEX_",
            "GH_",
            "GIT_",
            "GITHUB_",
            "ELECTRON_",
            "SSH_",
            "TAKTGEBER_",
        ]
        .iter()
        .any(|prefix| k.starts_with(prefix))
        {
            cmd.env_remove(name);
        }
    }
    match (cli, key) {
        ("claude", Some(k)) => {
            let dir = tools.data.join("claude-api");
            private_dir(&dir)?;
            cmd.env("CLAUDE_CONFIG_DIR", dir)
                .env("ANTHROPIC_API_KEY", k);
        }
        ("claude", None) => {
            for name in ["CLAUDE_CODE_OAUTH_TOKEN", "CLAUDE_CONFIG_DIR"] {
                if let Some(v) = env::var_os(name) {
                    cmd.env(name, v);
                }
            }
        }
        ("codex", _) => {
            let home = tools
                .data
                .join(if key.is_some() { "codex-api" } else { "codex" });
            private_dir(&home)?;
            cmd.env("CODEX_HOME", home);
            if let Some(k) = key {
                cmd.env("CODEX_API_KEY", k);
            }
        }
        ("opencode", None) => {}
        _ => bail!("Unknown agent"),
    }
    Ok(cmd)
}
impl Cli {
    pub fn new(tools: Tools, keys: Keys) -> Result<Self> {
        for mode in ["write", "read"] {
            let dir = tools.data.join("opencode").join(mode);
            private_dir(&dir)?;
            let config = json!({"permission":{"*":"deny","read":"allow","grep":"allow","glob":"allow","edit":if mode=="write"{"allow"}else{"deny"},"external_directory":"deny"}});
            fs::write(dir.join("opencode.json"), config.to_string())?;
        }
        Ok(Self { tools, keys })
    }
    fn command(&self, step: &Step, write: bool) -> Result<Command> {
        let cli = step.engine.trim_end_matches("-api");
        let key = if cli != step.engine {
            Some(
                self.keys
                    .lock()
                    .unwrap()
                    .get(cli)
                    .cloned()
                    .with_context(|| format!("Set the API key for {cli} on the host"))?,
            )
        } else {
            None
        };
        let mut cmd = isolated(&self.tools, cli, key.as_deref())?;
        let mode = if write { "write" } else { "read" };
        match cli {
            "opencode" => {
                let dir = self.tools.data.join("opencode").join(mode);
                cmd.env("XDG_CONFIG_HOME", self.tools.data.join("xdg"))
                    .env("OPENCODE_CONFIG_DIR", &dir)
                    .env("OPENCODE_CONFIG", dir.join("opencode.json"))
                    .args([
                        "run",
                        "--standalone",
                        "--archived",
                        "--format",
                        "json",
                        "--title",
                        "Archangel Protocol",
                        "-m",
                        &step.model,
                    ]);
            }
            "claude" => {
                cmd.args([
                    "-p",
                    "--restricted",
                    "--safe-mode",
                    "--strict-mcp-config",
                    "--setting-sources",
                    "",
                    "--tools",
                    if write {
                        "Read,Grep,Glob,Edit,Write"
                    } else {
                        "Read,Grep,Glob"
                    },
                ]);
                if write {
                    cmd.args(["--permission-mode", "acceptEdits"]);
                }
                cmd.args([
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--model",
                    &step.model,
                    "--json-schema",
                    &schema(write).to_string(),
                ]);
            }
            "codex" => configure_codex(&mut cmd, mode, &step.model)?,
            _ => bail!("Unknown agent"),
        }
        Ok(cmd)
    }
}

fn configure_codex(cmd: &mut Command, mode: &str, model: &str) -> Result<()> {
    let path = serde_json::to_string(&env::current_exe()?)?;
    let mcp = format!(
        r#"mcp_servers.taktgeber={{command={path},args=["--agent-files","{mode}"],required=true,default_tools_approval_mode="approve"}}"#
    );
    cmd.args([
        "exec",
        "--ephemeral",
        "--ignore-user-config",
        "--ignore-rules",
        "--no-subagents",
        "--no-read-memories",
        "--web-search",
        "disabled",
        "--skip-git-repo-check",
        "--sandbox",
        "read-only",
    ]);
    for disabled in [
        "shell_tool",
        "unified_exec",
        "apps",
        "browser_use",
        "plugins",
        "view_image",
        "image_generation",
        "goals",
    ] {
        cmd.args(["--disable", disabled]);
    }
    cmd.args([
        "-c",
        r#"approval_policy="never""#,
        "-c",
        &mcp,
        "--model",
        model,
        "--json",
        "-",
    ]);
    Ok(())
}

fn tool(name: &str, args: &Value) -> String {
    let name = name.to_ascii_lowercase();
    let path = ["path", "file_path", "filePath"]
        .into_iter()
        .find_map(|k| args[k].as_str())
        .or_else(|| {
            args["patchText"].as_str()?.lines().find_map(|l| {
                l.strip_prefix("*** ")?
                    .split_once(" File: ")
                    .map(|(_, p)| p)
            })
        })
        .unwrap_or("")
        .replace('\\', "/");
    let file = shorten(path.rsplit("/src/").next().unwrap_or(""), 90);
    if name.contains("read") {
        format!("Reading {file}")
    } else if name.contains("grep") {
        format!(
            "Searching for “{}”",
            shorten(args["pattern"].as_str().unwrap_or(""), 60)
        )
    } else if name.contains("glob") {
        "Searching files".into()
    } else if ["edit", "write", "patch"].iter().any(|s| name.contains(s)) {
        format!("Editing {file}")
    } else {
        "Writing result".into()
    }
}
#[derive(Default)]
struct Collector {
    buffer: Vec<u8>,
    usage: Usage,
    missing_cost: bool,
    answer: Option<Value>,
    text: String,
    error: String,
}
fn tokens(v: &Value) -> i64 {
    v.as_i64().unwrap_or(0).clamp(0, 1_000_000_000)
}
impl Collector {
    fn cost(&mut self, full: i64, cached: i64, usd: &Value) {
        let n = full + (cached + 5) / 10;
        self.usage.tokens += n;
        self.usage.cached += cached;
        if let Some(value) = usd.as_f64().filter(|x| *x > 0.) {
            if !self.missing_cost {
                self.usage.usd = Some(self.usage.usd.unwrap_or_default() + value);
            }
        } else if n > 0 {
            self.missing_cost = true;
            self.usage.usd = None;
        }
    }
    fn line(&mut self, cli: &str, e: Value) -> Option<String> {
        let typ = e["type"].as_str()?;
        match cli {
            "claude" => self.claude(typ, &e),
            "opencode" => self.opencode(typ, &e),
            "codex" => self.codex(typ, &e),
            _ => None,
        }
    }

    fn claude(&mut self, typ: &str, e: &Value) -> Option<String> {
        match typ {
            "assistant" => {
                let c = e["message"]["content"].as_array()?;
                if let Some(t) = c.iter().find(|v| v["type"] == "tool_use") {
                    return Some(tool(t["name"].as_str()?, &t["input"]));
                }
                return Some(shorten(c.iter().find_map(|v| v["text"].as_str())?, 240));
            }
            "result" => {
                let u = &e["usage"];
                self.cost(
                    tokens(&u["input_tokens"])
                        + tokens(&u["output_tokens"])
                        + tokens(&u["cache_creation_input_tokens"]),
                    tokens(&u["cache_read_input_tokens"]),
                    &e["total_cost_usd"],
                );
                if e["is_error"] == true || e["subtype"] != "success" {
                    self.error = e["result"]
                        .as_str()
                        .or(e["subtype"].as_str())
                        .unwrap_or("Claude failed")
                        .into();
                } else {
                    if !e["structured_output"].is_null() {
                        self.answer = Some(e["structured_output"].clone());
                    }
                    self.text = e["result"].as_str().unwrap_or("").into();
                }
            }
            _ => {}
        }
        None
    }

    fn opencode(&mut self, typ: &str, e: &Value) -> Option<String> {
        let p = &e["part"];
        match typ {
            "tool_use" => {
                return Some(tool(p["tool"].as_str()?, &p["state"]["input"]));
            }
            "text" => {
                self.text = p["text"].as_str()?.into();
                return Some("Writing result".into());
            }
            "error" => {
                let err = &e["error"];
                self.error = err["data"]["message"]
                    .as_str()
                    .or(err["message"].as_str())
                    .unwrap_or("OpenCode request failed")
                    .into();
            }
            "step_finish" => {
                let t = &p["tokens"];
                self.cost(
                    tokens(&t["input"])
                        + tokens(&t["output"])
                        + tokens(&t["reasoning"])
                        + tokens(&t["cache"]["write"]),
                    tokens(&t["cache"]["read"]),
                    &p["cost"],
                );
            }
            _ => {}
        }
        None
    }

    fn codex(&mut self, typ: &str, e: &Value) -> Option<String> {
        let i = &e["item"];
        match typ {
            "turn.failed" => {
                self.error = "Codex: Task failed. Check your sign-in, model, and quota.".into()
            }
            "turn.completed" => {
                let u = &e["usage"];
                let input = tokens(&u["input_tokens"]);
                let cached = tokens(&u["cached_input_tokens"]).min(input);
                self.cost(
                    input - cached + tokens(&u["output_tokens"]),
                    cached,
                    &Value::Null,
                );
            }
            _ if i["type"] == "mcp_tool_call" => {
                return Some(
                    if i["tool"] == "edit" {
                        "Editing files"
                    } else {
                        "Reading files"
                    }
                    .into(),
                );
            }
            _ if i["type"] == "agent_message" => {
                self.text = i["text"].as_str()?.into();
                return Some("Writing result".into());
            }
            _ => {}
        }
        None
    }
    fn ingest(
        &mut self,
        cli: &str,
        data: &[u8],
        beat: &mut dyn FnMut(Beat) -> Result<()>,
    ) -> Result<()> {
        for chunk in data.split_inclusive(|c| *c == b'\n') {
            ensure!(
                self.buffer.len() + chunk.len() <= 16_000_000,
                "Agent response too large"
            );
            self.buffer.extend_from_slice(chunk);
            if chunk.last() != Some(&b'\n') {
                continue;
            }
            let parsed = serde_json::from_slice::<Value>(&self.buffer);
            self.buffer.clear();
            if let Ok(e) = parsed {
                let step = self.line(cli, e);
                beat(Beat::Progress(step.as_deref(), &self.usage))?;
            }
        }
        Ok(())
    }
    fn result(self, exit: process::Exit, api: bool) -> Result<Value> {
        if !self.error.is_empty() || exit.code != 0 {
            if api {
                bail!("API request failed. Check your key, model, and quota.");
            }
            let msg = if !self.error.is_empty() {
                self.error
            } else if !exit.error.is_empty() {
                exit.error
            } else {
                format!("Exit {}", exit.code)
            };
            bail!("{}", shorten(&msg, 300));
        }
        if let Some(v) = self.answer {
            return Ok(v);
        }
        let invalid = || Fault::Agent("Response is not valid JSON".into());
        let (Some(a), Some(b)) = (self.text.find('{'), self.text.rfind('}')) else {
            bail!(invalid())
        };
        Ok(
            serde_json::from_str(self.text.get(a..=b).ok_or_else(invalid)?)
                .map_err(|_| invalid())?,
        )
    }
}
impl Agent for Cli {
    fn run(
        &self,
        r: Request,
        cancel: &Cancel,
        beat: &mut dyn FnMut(Beat) -> Result<()>,
    ) -> Result<Value> {
        let cli = r.step.engine.trim_end_matches("-api");
        let mut cmd = self.command(r.step, r.write)?;
        let deadline = Deadline {
            idle: Some(Duration::from_secs(r.limits.idle_min * 60)),
            hard: Duration::from_secs(r.limits.hard_min * 60),
        };
        let mut data = Collector::default();
        let exit = process::supervise(
            cmd.current_dir(r.dir),
            r.prompt,
            deadline,
            cancel,
            |event| match event {
                process::Event::Started(pid) => beat(Beat::Started(pid)),
                process::Event::Output(bytes) => data.ingest(cli, bytes, beat),
            },
        )?;
        data.ingest(cli, b"\n", beat)?;
        data.result(exit, cli != r.step.engine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parsers_preserve_usage_and_split_utf8() -> Result<()> {
        let mut c = Collector::default();
        c.line("claude",json!({"type":"result","subtype":"success","structured_output":{"a":1},"usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":100},"total_cost_usd":0.001}));
        assert_eq!(c.usage.tokens, 25);
        assert_eq!(c.usage.usd, Some(0.001));
        assert_eq!(c.answer, Some(json!({"a":1})));
        let mut c = Collector::default();
        c.line("codex",json!({"type":"turn.completed","usage":{"input_tokens":110,"output_tokens":5,"cached_input_tokens":100}}));
        assert_eq!(c.usage.tokens, 25);
        let mut c = Collector::default();
        c.line("opencode",json!({"type":"step_finish","part":{"tokens":{"input":10,"output":5,"reasoning":5,"cache":{"read":100}}}}));
        assert_eq!(c.usage.tokens, 30);
        assert_eq!(c.usage.cached, 100);
        let s =
            json!({"type":"text","part":{"text":"```json\n{\"a\":\"ö\"}\n```"}}).to_string() + "\n";
        for b in s.as_bytes() {
            c.ingest("opencode", &[*b], &mut |_| Ok(()))?;
        }
        assert_eq!(
            c.result(
                process::Exit {
                    code: 0,
                    error: String::new()
                },
                false
            )?,
            json!({"a":"ö"})
        );
        Ok(())
    }
    #[test]
    fn api_failure_is_redacted() {
        let err = Collector::default()
            .result(
                process::Exit {
                    code: 1,
                    error: "secret".into(),
                },
                true,
            )
            .unwrap_err();
        assert!(!err.to_string().contains("secret"));
    }
}
