//! Shared command endpoint for the desktop and authenticated workflow clients.
use crate::{
    agent::Keys,
    catalog::Catalog,
    decide::{Action, Stage, can, decide},
    engine::{Engine, State},
    github::filter_options,
    model::*,
    now,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};

mod alerts;
pub use alerts::{Notice, Summary};

pub struct Service {
    pub engine: Arc<Engine>,
    pub catalog: Arc<Catalog>,
    pub keys: Keys,
}

pub(crate) fn text<'a>(b: &'a Value, k: &str) -> Result<&'a str> {
    b[k].as_str().with_context(|| format!("Missing {k}"))
}
fn number(b: &Value, k: &str) -> Result<i64> {
    b[k].as_i64()
        .or_else(|| b[k].as_str()?.parse().ok())
        .filter(|n| *n > 0)
        .with_context(|| format!("Invalid {k}"))
}
fn open_item(s: &State, b: &Value) -> Result<Item> {
    s.db.item(text(b, "flow")?, number(b, "number")?)?
        .context("Item is no longer open")
}
fn check_head(i: &Item, b: &Value) -> Result<()> {
    ensure!(
        i.head == text(b, "head")?,
        "This item has changed. Review the latest version."
    );
    Ok(())
}
fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn check_repositories(s: &State, targets: &[Flow]) -> Result<()> {
    for existing in s.db.flows()? {
        let f = existing.flow;
        ensure!(
            !targets.iter().any(|t| t.root() != f.root()
                && t.source == f.source
                && t.repo.eq_ignore_ascii_case(&f.repo)),
            "A workflow already uses this source for {}.",
            f.repo
        );
    }
    Ok(())
}

// Keep the text response compatible with connected version 2 clients.
fn patch_preview(mut diff: String) -> String {
    if let Some((cut, _)) = diff.char_indices().nth(400_000) {
        diff.truncate(cut);
        diff.insert_str(
            0,
            "Incomplete diff: only the first 400,000 characters are shown.\n\n",
        );
    }
    diff
}

impl Service {
    pub(crate) fn personal_login(&self) -> Option<String> {
        self.engine.gh.installation()?.personal_login()
    }
    pub fn state(&self) -> Result<Value> {
        let mut v = self.catalog.snapshot();
        v["providers"]["api"] = json!(self.keys.lock().unwrap().keys().collect::<Vec<_>>());
        let s = self.engine.state();
        let db = &s.db;
        let gh = self.engine.gh.as_ref();
        let running = db.running()?;
        v["now"] = json!(now());
        v["beat"] = json!(s.beat);
        v["githubApp"] = json!(gh.installation().map(|app| app.status()));
        v["personalLogin"] = json!(self.personal_login());
        v["events"] = json!(db.events()?);
        v["settings"] = json!(db.settings()?);
        let mut flows = Vec::new();
        for w in db.flows()? {
            let f = w.flow;
            let id = &f.id;
            let rows = db.overview(&f)?;
            let status = s.status(gh, &f, &rows, w.error.as_deref())?;
            let choices = s.choices(id).cloned().unwrap_or_else(|| {
                let items = rows.iter().map(|r| r.item.clone()).collect::<Vec<_>>();
                filter_options(&items, &[], &[])
            });
            let items=rows.iter().map(|r|{
                let i=&r.item;let d=&r.decision;
                let next=if let Some(Action::Review{step})=&d.action{Some(&step.name)}else{None};
                json!({"number":i.number,"title":i.title,"author":i.author,"lines":i.lines,"bot":i.bot_threads.len(),
                    "stage":d.stage,"reason":d.reason,"acting":d.action.is_some(),"sensitive":i.sensitive,"nextReview":next})
            }).collect::<Vec<_>>();
            let jobs=running.iter().filter(|r|&r.flow==id).map(|r|json!({
                "id":r.id,"number":r.number,"pass":r.pass,"step":r.step,"model":r.model,"started":r.started,"beat":r.beat,
                "tokens":r.tokens,"usd":r.usd,"savedBytes":r.saved_bytes,"output":s.output(r.id).cloned().unwrap_or_default()
            })).collect::<Vec<_>>();
            let family = f.writer.family();
            let identity = if gh.is_app(&f.repo) {
                "GitHub App"
            } else {
                "Personal"
            };
            flows.push(json!({
                "flow":f,"api":gh.budget(&f.repo).snapshot(identity),"baseRed":w.base_red,"draining":s.draining(id),
                "scanned":w.scanned,"error":w.error,"status":status,"stats":db.stats(id)?,"done":db.done(id)?,
                "sameFamily":!f.steps.is_empty() && f.steps.iter().all(|s|s.family()==family),
                "choices":choices,"recent":db.recent(id)?,"efficiency":db.efficiency(id)?,"running":jobs,"items":items
            }));
        }
        v["flows"] = Value::Array(flows);
        Ok(v)
    }

    fn create(&self, b: &Value) -> Result<Value> {
        let source: Source =
            serde_json::from_value(b["source"].clone()).context("Unknown source")?;
        let raw = text(b, "repo")?.trim().trim_end_matches('/');
        let raw = raw.strip_prefix("https://github.com/").unwrap_or(raw);
        let name = raw.strip_suffix(".git").unwrap_or(raw);
        ensure!(valid_repo(name), "Enter the repository as owner/repo");
        let gh = &self.engine.gh;
        let info = gh.repo_info(name)?;
        let mut flow = Flow::new(&new_id(), source, &info.name);
        flow.merge_method = info.method;
        flow.base = info.base;
        flow.push_repo = info.push_repo;
        if gh.has_file(&flow.repo, "AGENTS.md")? {
            flow.rule_files = vec!["AGENTS.md".into()];
        }
        {
            let s = self.engine.state();
            check_repositories(&s, std::slice::from_ref(&flow))?;
            s.db.save(&flow)?;
        }
        self.engine.scan(&flow.id)?;
        Ok(json!({"id":flow.id}))
    }

    fn targets(
        &self,
        root: &Flow,
        edited: &Flow,
        previous: &[Flow],
        input: &Value,
    ) -> Result<Vec<Flow>> {
        let names: Vec<String> = match input.get("repositories") {
            Some(v) => serde_json::from_value(v.clone()).context("Invalid repository list")?,
            None => previous
                .iter()
                .filter(|f| f.id != root.id)
                .map(|f| f.repo.clone())
                .collect(),
        };
        ensure!(
            names.len() <= 50 && names.iter().all(|n| valid_repo(n)),
            "Enter up to 50 additional repositories as owner/repo."
        );
        let mut used = HashSet::new();
        let mut targets = Vec::new();
        // Resolve every destination before taking the write lock. Preserve per-repo branches and history.
        for name in std::iter::once(&root.repo).chain(&names) {
            let mut f = edited.clone();
            if let Some(old) = previous.iter().find(|p| p.repo.eq_ignore_ascii_case(name)) {
                if old.id != edited.id {
                    f.id = old.id.clone();
                    f.repo = old.repo.clone();
                    f.base = old.base.clone();
                    f.push_repo = old.push_repo.clone();
                }
            } else {
                let info = self.engine.gh.repo_info(name)?;
                f.id = new_id();
                f.repo = info.name;
                f.base = info.base;
                f.push_repo = info.push_repo;
            }
            ensure!(
                used.insert(f.repo.to_ascii_lowercase()),
                "Duplicate repository: {}",
                f.repo
            );
            f.group = (!names.is_empty()).then(|| root.id.clone());
            for file in &f.rule_files {
                ensure!(
                    self.engine.gh.has_file(&f.repo, file)?,
                    "Rule file “{file}” was not found in {}",
                    f.repo
                );
            }
            targets.push(f);
        }
        Ok(targets)
    }
    fn save(&self, id: &str, input: &Value) -> Result<Value> {
        let previous = self.engine.state().db.group(id)?;
        let edited = previous
            .iter()
            .find(|f| f.id == id)
            .context("Unknown workflow")?
            .edit(input.clone())?;
        let root = previous
            .iter()
            .find(|f| f.root() == f.id)
            .context("Missing primary repository")?;
        let targets = self.targets(root, &edited, &previous, input)?;
        let removed = previous
            .iter()
            .filter(|p| !targets.iter().any(|f| p.id == f.id))
            .collect::<Vec<_>>();
        {
            let mut s = self.engine.state();
            ensure!(
                s.db.group(id)? == previous,
                "Workflow changed. Reload and try again."
            );
            if !removed.is_empty() || previous.len() != targets.len() {
                ensure!(
                    !previous.iter().any(|f| f.on || s.busy(&f.id)),
                    "Stop the workflow and let pending requests finish before changing repositories."
                );
            }
            ensure!(
                removed.is_empty()
                    || input["removeRepositories"]
                        == json!(removed.iter().map(|f| &f.repo).collect::<Vec<_>>()),
                "Confirm the repositories to remove."
            );
            check_repositories(&s, &targets)?;
            s.db.tx(|| {
                for f in &targets {
                    if previous.iter().any(|p| p.id == f.id) {
                        s.db.update(f)?;
                    } else {
                        s.db.save(f)?;
                    }
                }
                for f in &removed {
                    s.db.remove(&f.id)?;
                }
                Ok(())
            })?;
            for f in removed {
                s.forget(&f.id);
            }
        }
        for f in &targets {
            self.engine.scan(&f.id)?;
        }
        Ok(json!({"id":root.id}))
    }

    fn control(&self, act: &str, id: &str) -> Result<()> {
        let mut s = self.engine.state();
        let group = s.db.group(id)?;
        if act == "start" {
            ensure!(
                !group.iter().any(|f| s.draining(&f.id)),
                "This workflow is finishing its remaining steps."
            );
            ensure!(
                group.iter().all(|f| self.engine.gh.configured(&f.repo)),
                "GitHub App key required. Check settings."
            );
            s.db.tx(|| {
                for f in &group {
                    s.db.save(&Flow {
                        on: true,
                        ..f.clone()
                    })?;
                    s.db.event("info", "Started", Some(&f.id), None)?;
                }
                Ok(())
            })?;
            drop(s);
            for f in group {
                self.engine.scan(&f.id)?;
            }
        } else {
            s.stop(&group, act == "drain")?;
            if act == "remove" {
                ensure!(
                    !group.iter().any(|f| s.busy(&f.id)),
                    "Wait for pending requests to finish before deleting this workflow."
                );
                s.db.tx(|| {
                    for f in &group {
                        s.db.remove(&f.id)?;
                    }
                    Ok(())
                })?;
                for f in group {
                    s.forget(&f.id);
                }
            }
        }
        Ok(())
    }

    fn task(&self, act: &str, b: &Value) -> Result<()> {
        let s = self.engine.state();
        let db = &s.db;
        let f = db.flow(text(b, "flow")?)?;
        ensure!(f.source == Source::Tasks, "Wrong workflow");
        let i = if act == "addTask" {
            None
        } else {
            let i = open_item(&s, b)?;
            check_head(&i, b)?;
            ensure!(!s.busy_item(&i), "An agent is already working on this item");
            Some(i)
        };
        db.tx(|| {
            if act == "removeTask" {
                db.remove_task(&f.id, i.context("Unknown task")?.number)?;
            } else {
                let title = text(b, "title")?.trim();
                let body = b["body"].as_str().unwrap_or("").trim();
                ensure!(
                    !title.is_empty() && title.chars().count() <= 200,
                    "Describe the task in up to 200 characters"
                );
                ensure!(
                    body.chars().count() <= 16_000,
                    "Enter up to 16,000 characters"
                );
                if let Some(i) = i {
                    db.edit_task(&f.id, i.number, title, body)?;
                } else {
                    db.add_task(&f.id, title, body)?;
                }
            }
            s.sync_tasks(&f)
        })
    }

    fn item(&self, act: &str, b: &Value) -> Result<Value> {
        let s = self.engine.state();
        let db = &s.db;
        let i = open_item(&s, b)?;
        let f = db.flow(&i.flow)?;
        let facts = db
            .facts(&f)?
            .remove(&i.number)
            .context("Item is no longer open")?;
        let runs = db.runs(&i)?;
        let d = decide(&i, &runs, &f, &facts);
        let can = can(&i, &runs, &f, &facts);
        if act == "detail" {
            let task = if f.source == Source::Tasks {
                db.tasks(&f.id)?.into_iter().find(|t| t.number == i.number)
            } else {
                None
            };
            return Ok(
                json!({"item":i,"source":f.source,"d":d,"can":can,"runs":db.history(&i.flow,i.number)?,"task":task,"personalLogin":self.personal_login()}),
            );
        }
        check_head(&i, b)?;
        ensure!(
            b["personalLogin"] == json!(self.personal_login()),
            "GitHub account changed. Reopen this item."
        );
        ensure!(!s.busy_item(&i), "An agent is already working on this item");
        ensure!(
            !s.draining(&i.flow),
            "This workflow is finishing its remaining steps."
        );
        if act == "recheck" {
            db.reset(&i.flow, i.number)?;
        } else {
            ensure!(
                can[act] == true
                    || (act == "nofix" && d.stage == Stage::Patch && d.action.is_none()),
                "This action is currently unavailable"
            );
            db.mark(&i, act)?;
        }
        Ok(Value::Null)
    }

    pub fn call(&self, act: &str, b: &Value) -> Result<Value> {
        match act {
            "state" => return self.state(),
            "create" => return self.create(b),
            "save" => return self.save(text(b, "id")?, &b["flow"]),
            "start" | "stop" | "drain" | "remove" => self.control(act, text(b, "id")?)?,
            "scan" => {
                self.engine.scan(text(b, "id")?)?;
                self.catalog.refresh();
            }
            "kill" => self.engine.state().stop_job(number(b, "run")?),
            "setting" => self
                .engine
                .state()
                .db
                .setting(text(b, "key")?, &b["value"])?,
            "addTask" | "editTask" | "removeTask" => self.task(act, b)?,
            "detail" | "recheck" | "merge" | "push" | "post" | "open" | "pick" | "fix"
            | "nofix" | "skip" => return self.item(act, b),
            "repositories" => {
                let f = self.engine.state().db.flow(text(b, "id")?)?;
                return Ok(json!(self.engine.gh.repositories(&f.repo)?));
            }
            "patch" => {
                let id = text(b, "flow")?;
                let n = number(b, "number")?;
                let run = number(b, "run")?;
                let (repo, output) = {
                    let s = self.engine.state();
                    let out =
                        s.db.history(id, n)?
                            .into_iter()
                            .find(|r| r.id == run)
                            .and_then(|r| r.out)
                            .context("No changes available")?;
                    (s.db.flow(id)?.repo, out)
                };
                let diff = self.engine.ws.patch(
                    &repo,
                    &output.from.context("No base revision")?,
                    &output.commit.context("No changes available")?,
                )?;
                return Ok(Value::String(patch_preview(diff)));
            }
            _ => bail!("Unknown action"),
        }
        Ok(Value::Null)
    }
}

#[test]
fn patch_preview_warns_only_when_it_drops_content() {
    let full = "ä".repeat(400_000);
    assert_eq!(patch_preview(full.clone()), full);
    let cut = patch_preview(format!("{full}x"));
    assert!(cut.starts_with("Incomplete diff:"));
    assert!(cut.ends_with(&full));
}
