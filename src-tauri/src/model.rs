//! The wire format is shared with the existing dashboard, remote clients and SQLite snapshots.
use crate::shorten;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

pub const BUILD: &str = "Bauen"; // Stored by 1.x and 2.x.
pub const FIX: &str = "Fix";
pub fn label(pass: &str) -> &str {
    if pass == BUILD { "Build" } else { pass }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Prs,
    Issues,
    Tasks,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Flow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub id: String,
    pub name: String,
    pub source: Source,
    pub repo: String,
    pub on: bool,
    pub merge_method: String,
    pub base: String,
    pub push_repo: String,
    pub conditions: Conditions,
    pub review: Review,
    pub steps: Vec<Step>,
    pub writer: Step,
    pub rules: Vec<String>,
    pub rule_files: Vec<String>,
    pub language: String,
    pub then: Then,
    pub commit: Commit,
    pub economy: Economy,
    pub limits: Limits,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conditions {
    pub skip_drafts: bool,
    pub ci: bool,
    pub required_checks: Vec<String>,
    pub max_lines: i64,
    pub block_labels: Vec<String>,
    pub only_labels: Vec<String>,
    pub only_authors: Vec<String>,
    pub skip_assigned: bool,
    pub pick: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    pub use_bot: bool,
    pub judge_bot: bool,
    pub bots: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub name: String,
    pub engine: String,
    pub model: String,
    pub focus: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fallback: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_rate: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Then {
    pub findings: String,
    pub ci: String,
    pub conflict: String,
    pub push: String,
    pub merge: String,
    pub auto_needs_bot: bool,
    pub open: String,
    pub draft: bool,
    pub rounds: usize,
    pub sensitive_paths: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Commit {
    pub signoff: bool,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Economy {
    pub compact: bool,
    pub quiet_min: i64,
    pub profile: String,
    pub per_run: i64,
    pub delta: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub slots: usize,
    pub daily_tokens: i64,
    pub daily_usd: f64,
    pub idle_min: u64,
    pub hard_min: u64,
    pub max_diff_kb: usize,
    pub merges_per_hour: i64,
}

pub fn valid_repo(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    !owner.is_empty()
        && !name.is_empty()
        && repo.len() <= 200
        && !matches!(name, "." | "..")
        && owner
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

pub fn valid_branch(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.ends_with('.')
        && !s.contains("..")
        && !s.contains("@{")
        && !s.chars().any(|c| c.is_control() || " ~^:?*[\\".contains(c))
        && s.split('/').all(valid_component)
}

fn valid_component(c: &str) -> bool {
    !c.is_empty() && !c.starts_with('.') && !c.ends_with(".lock")
}

pub fn bot_login(s: &str) -> String {
    let name = s.trim().trim_start_matches('@').to_ascii_lowercase();
    name.strip_suffix("[bot]").unwrap_or(&name).to_owned()
}

impl Step {
    fn parse_rates(step: &mut Value) -> Result<()> {
        for field in ["rate", "fallbackRate"] {
            if let Some(val) = step.get_mut(field) {
                number(val, true, field)?;
            }
        }
        Ok(())
    }
    pub fn family(&self) -> String {
        let m = self.model.to_lowercase();
        if self.engine.starts_with("claude") || m.contains("claude") || m.contains("anthropic") {
            "claude".into()
        } else if self.engine.starts_with("codex") || m.contains("gpt") || m.contains("openai") {
            "gpt".into()
        } else if m.contains("gemini") {
            "gemini".into()
        } else {
            m.rsplit('/')
                .next()
                .unwrap_or("")
                .split(['-', '#'])
                .next()
                .unwrap_or("")
                .into()
        }
    }

    fn validate(&mut self, writer: bool, needs_price: bool) -> Result<()> {
        self.name = shorten(self.name.trim(), 40);
        self.focus = shorten(self.focus.trim(), 2000);
        self.model = self.model.trim().into();
        self.fallback = self.fallback.trim().into();
        ensure!(
            matches!(
                self.engine.as_str(),
                "opencode" | "claude" | "codex" | "claude-api" | "codex-api"
            ),
            "Invalid agent"
        );
        ensure!(
            !self.name.is_empty() && !self.model.is_empty(),
            "Each step needs a name and a model"
        );
        ensure!(
            self.model != self.fallback
                && [&self.model, &self.fallback].iter().all(|s| s.len() <= 120
                    && !s.starts_with('-')
                    && !s.chars().any(char::is_control)),
            "Invalid or duplicate model"
        );
        if self.fallback.is_empty() {
            self.fallback_rate = None;
        } else if writer {
            let other = Step {
                model: self.fallback.clone(),
                ..self.clone()
            };
            ensure!(
                other.family() == self.family(),
                "The fallback writer must use the same model family for PR attribution."
            );
        }
        for rate in [self.rate, self.fallback_rate].into_iter().flatten() {
            ensure!((0.0..=1e6).contains(&rate), "Invalid USD amount");
        }
        if needs_price {
            ensure!(
                self.rate.unwrap_or(0.) > 0.
                    && (self.fallback.is_empty() || self.fallback_rate.unwrap_or(0.) > 0.),
                "Enter a rate for every model, including writers and fallbacks, to set a USD limit."
            );
        }
        Ok(())
    }
}

fn defaults(id: &str, source: Source, repo: &str) -> Value {
    let pr = source == Source::Prs;
    let suffix = match source {
        Source::Prs => "PRs",
        Source::Issues => "Issues",
        Source::Tasks => "Tasks",
    };
    let model = "openai/gpt-6.2-sol#medium";
    json!({
        "id":id, "name":format!("{} {suffix}",repo.rsplit('/').next().unwrap_or(repo)), "source":source,
        "repo":repo,"on":false,"mergeMethod":"squash","base":"main","pushRepo":repo,
        "conditions":{"skipDrafts":true,"ci":true,"requiredChecks":[],"maxLines":1500,
            "blockLabels":if pr { ["no-auto-merge","do-not-merge","wip"] } else { ["wontfix","question","blocked"] },
            "onlyLabels":[],"onlyAuthors":[],"skipAssigned":true,"pick":true},
        "review":{"useBot":pr,"judgeBot":true,"bots":[]},
        "steps":[
            {"name":"Review","engine":"opencode","model":model,"focus":"Correctness: logic errors, broken callers, missing error handling, regressions, and test coverage."},
            {"name":"Security","engine":"opencode","model":model,"focus":"Verify the project's safety requirements, privacy, permissions, and secure implementation conventions."}
        ],
        "writer":{"name":if pr {FIX} else {BUILD},"engine":"claude","model":"claude-opus-5-6","focus":"Smallest complete change. Match the style of the surrounding code."},
        "rules":[
            "The change does what title and description claim, and nothing unrelated.",
            "No regression for existing callers or users.",
            "New behaviour is covered by a test, or the reason for not testing it is evident.",
            "No secrets, private data or generated junk is committed."
        ],
        "ruleFiles":[],"language":"English",
        "then":{"findings":"click","ci":"wait","conflict":"wait","push":"click","merge":"click","autoNeedsBot":true,"open":"click","draft":false,"rounds":3,"sensitivePaths":[".github/","AGENTS.md","install.sh"]},
        "commit":{"signoff":false,"note":""},
        "economy":{"compact":false,"quietMin":0,"profile":"quality","perRun":0,"delta":false},
        "limits":{"slots":3,"dailyTokens":3000000,"dailyUsd":0,"idleMin":6,"hardMin":if pr {20} else {45},"maxDiffKb":200,"mergesPerHour":6}
    })
}

fn fill(input: &mut Value, defaults: Value) {
    if let (Value::Object(input), Value::Object(defaults)) = (input, defaults) {
        for (k, v) in defaults {
            if let Some(i) = input.get_mut(&k) {
                fill(i, v)
            } else {
                input.insert(k, v);
            }
        }
    }
}

fn number(v: &mut Value, decimal: bool, field: &str) -> Result<()> {
    if v.is_null() || (decimal && *v == "") {
        *v = json!(0);
        return Ok(());
    }
    let n = v
        .as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
        .with_context(|| format!("{field}: enter a number"))?;
    *v = if decimal {
        json!(n)
    } else {
        json!(n.round() as i64)
    };
    Ok(())
}

impl Flow {
    pub fn new(id: &str, source: Source, repo: &str) -> Self {
        serde_json::from_value(defaults(id, source, repo)).expect("valid workflow defaults")
    }
    pub fn root(&self) -> &str {
        self.group.as_deref().unwrap_or(&self.id)
    }
    pub fn pr(&self) -> bool {
        self.source == Source::Prs
    }
    pub fn sensitive(&self, path: &str) -> bool {
        self.then.sensitive_paths.iter().any(|rule| {
            if rule.ends_with('/') {
                path.starts_with(rule)
            } else {
                path == rule
                    || path
                        .strip_suffix(rule)
                        .is_some_and(|prefix| prefix.ends_with('/'))
            }
        })
    }
    pub fn upgrade(mut v: Value) -> Result<Self> {
        let d = defaults(
            v["id"].as_str().context("Missing workflow ID")?,
            serde_json::from_value(v["source"].clone())?,
            v["repo"].as_str().context("Missing repository")?,
        );
        if v["economy"]["profile"].is_null() && v["economy"]["compact"] == true {
            v["economy"]["profile"] = json!("balanced");
        }
        fill(&mut v, d);
        let mut f: Self = serde_json::from_value(v)?;
        f.validate()?;
        Ok(f)
    }

    pub fn edit(&self, mut v: Value) -> Result<Self> {
        ensure!(
            v.is_object() && v["writer"].is_object(),
            "Incomplete workflow"
        );
        let old = serde_json::to_value(self)?;
        for field in ["id", "group", "repo", "source", "on"] {
            v[field] = old[field].clone();
        }
        v["writer"]["name"] = json!(self.writer.name);
        if v["name"].as_str().unwrap_or("").trim().is_empty() {
            v["name"] = json!(self.name);
        }
        for (group, fields) in [
            ("conditions", &["maxLines"][..]),
            ("then", &["rounds"]),
            ("economy", &["quietMin", "perRun"]),
            (
                "limits",
                &[
                    "slots",
                    "dailyTokens",
                    "dailyUsd",
                    "idleMin",
                    "hardMin",
                    "maxDiffKb",
                    "mergesPerHour",
                ],
            ),
        ] {
            ensure!(v[group].is_object(), "Missing {group}");
            for field in fields {
                ensure!(!v[group][field].is_null(), "Missing {field}");
                number(&mut v[group][field], *field == "dailyUsd", field)?;
            }
        }
        Step::parse_rates(&mut v["writer"])?;
        for step in v["steps"].as_array_mut().context("Missing steps")? {
            Step::parse_rates(step)?;
        }
        let mut f: Self = serde_json::from_value(v)?;
        f.validate()?;
        ensure!(
            !self.on || self.then.merge == "auto" || f.then.merge != "auto",
            "Stop this workflow before switching to auto-merge."
        );
        Ok(f)
    }

    fn validate(&mut self) -> Result<()> {
        ensure!(
            valid_repo(&self.repo) && valid_repo(&self.push_repo),
            "Enter the repository as owner/repo"
        );
        ensure!(valid_branch(&self.base), "Invalid target branch");
        ensure!(
            matches!(self.merge_method.as_str(), "merge" | "rebase" | "squash"),
            "Invalid merge method"
        );
        self.name = shorten(self.name.trim(), 60);
        self.language = shorten(self.language.trim(), 30);
        if self.language.is_empty() {
            self.language = "English".into();
        }
        self.commit.note = shorten(self.commit.note.trim(), 1000);
        self.validate_filters()?;
        self.validate_automation()?;
        self.validate_steps()
    }

    fn validate_filters(&mut self) -> Result<()> {
        let c = &mut self.conditions;
        ensure!(
            (0..=1_000_000).contains(&c.max_lines),
            "Line limit: enter 0 to 1,000,000"
        );
        for list in [
            &mut c.block_labels,
            &mut c.only_labels,
            &mut c.only_authors,
            &mut c.required_checks,
            &mut self.review.bots,
            &mut self.rules,
            &mut self.rule_files,
            &mut self.then.sensitive_paths,
        ] {
            for s in &mut *list {
                *s = s.trim().to_owned();
                ensure!(s.chars().count() <= 500, "Rule or filter too long");
            }
            list.retain(|s| !s.is_empty());
            ensure!(list.len() <= 50, "Enter up to 50 entries");
        }
        ensure!(
            self.rule_files.len() <= 10
                && self
                    .rule_files
                    .iter()
                    .all(|x| !x.contains(['\\', ':', '\0'])
                        && x.split('/').all(|p| !matches!(p, "" | "." | ".."))),
            "Enter up to 10 repository-relative rule files"
        );
        self.review.use_bot &= self.pr();
        let mut seen = HashSet::new();
        for b in &mut self.review.bots {
            *b = bot_login(b);
        }
        self.review.bots.retain(|b| seen.insert(b.clone()));
        ensure!(
            self.review.bots.len() <= 10
                && self.review.bots.iter().all(|b| !b.is_empty()
                    && !b.starts_with('-')
                    && b.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')),
            "Enter up to 10 valid GitHub bot names."
        );
        Ok(())
    }

    fn validate_automation(&mut self) -> Result<()> {
        let t = &self.then;
        ensure!(
            matches!(t.findings.as_str(), "click" | "auto" | "fix")
                && [&t.ci, &t.conflict]
                    .iter()
                    .all(|s| matches!(s.as_str(), "wait" | "fix"))
                && [&t.push, &t.merge, &t.open]
                    .iter()
                    .all(|s| matches!(s.as_str(), "click" | "auto")),
            "Invalid automation setting"
        );
        ensure!((1..=10).contains(&t.rounds), "Use 1 to 10 fix rounds");
        let e = &mut self.economy;
        ensure!(
            matches!(e.profile.as_str(), "quality" | "balanced" | "economy")
                && (0..=120).contains(&e.quiet_min)
                && (0..=1_000_000_000).contains(&e.per_run),
            "Invalid token profile, delay or per-run limit"
        );
        e.compact = e.profile != "quality";
        e.delta &= e.compact;
        let l = &self.limits;
        ensure!(
            (1..=12).contains(&l.slots)
                && (0..=1_000_000_000).contains(&l.daily_tokens)
                && (0.0..=1e6).contains(&l.daily_usd)
                && (1..=60).contains(&l.idle_min)
                && (1..=180).contains(&l.hard_min)
                && (l.max_diff_kb == 0 || (10..=800).contains(&l.max_diff_kb))
                && (0..=100).contains(&l.merges_per_hour),
            "Invalid limits. Check concurrency, time, budget, diff size and merge rate."
        );
        Ok(())
    }

    fn validate_steps(&mut self) -> Result<()> {
        ensure!(
            !self.steps.is_empty() || (self.review.use_bot && !self.review.bots.is_empty()),
            "Select at least one review step or enable approval by a review bot."
        );
        ensure!(self.steps.len() <= 6, "Select up to six review steps");
        let mut names = HashSet::new();
        let needs_price = self.limits.daily_usd > 0.;
        for s in &mut self.steps {
            s.validate(false, needs_price)?;
            ensure!(
                !matches!(
                    s.name.as_str(),
                    FIX | BUILD | "merge" | "push" | "post" | "open"
                ) && names.insert(s.name.clone()),
                "Duplicate or reserved step name"
            );
        }
        self.writer.validate(true, needs_price)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Check {
    pub name: String,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<i64>,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Thread {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    #[serde(default)]
    pub flow: String,
    #[serde(default)]
    pub head_seen: i64,
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub author: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    pub head: String,
    pub origin: String,
    pub base: String,
    pub labels: Vec<String>,
    pub lines: i64,
    pub draft: bool,
    pub mergeable: String,
    pub checks: Vec<Check>,
    pub bot: String,
    pub bot_threads: Vec<Thread>,
    #[serde(default)]
    pub review_bots: Vec<String>,
    pub human_changes: bool,
    pub human_threads: Vec<Thread>,
    pub sensitive: bool,
    pub head_ref: String,
    pub head_repo: String,
    pub can_push: bool,
    pub assigned: bool,
    pub linked_pr: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Finding {
    pub severity: String,
    pub file: String,
    pub line: Option<i64>,
    pub text: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Assessment {
    pub id: String,
    pub status: String,
    #[serde(default)]
    pub note: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
    pub verdict: String,
    pub summary: String,
    pub findings: Vec<Finding>,
    pub rules: Vec<Assessment>,
    #[serde(default)]
    pub bot: Vec<Assessment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta_from: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Work {
    pub status: String,
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub addressed: Vec<Assessment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub sensitive: bool,
    #[serde(default)]
    pub pushed: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Run {
    pub id: i64,
    pub flow: String,
    pub number: i64,
    pub head: String,
    pub pass: String,
    pub model: String,
    pub status: String,
    pub fail_kind: Option<String>,
    pub error: Option<String>,
    pub verdict: Option<Verdict>,
    pub out: Option<Work>,
    pub pid: Option<u32>,
    pub started: i64,
    pub beat: i64,
    pub ended: Option<i64>,
    pub step: String,
    pub tokens: i64,
    pub usd: Option<f64>,
    pub saved_bytes: i64,
    pub cached: i64,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enabling_auto_merge_checks_the_saved_workflow_state() -> Result<()> {
        let mut f = Flow::new("one", Source::Prs, "o/r");
        let mut input = json!(f);
        input["then"]["merge"] = json!("auto");
        f.on = true;
        assert!(f.edit(input.clone()).is_err());
        f.on = false;
        let mut auto = f.edit(input)?;
        auto.on = true;
        assert_eq!(auto.edit(json!(auto))?, auto);
        assert_eq!(auto.edit(json!(f))?.then.merge, "click");
        Ok(())
    }

    #[test]
    fn migrate_and_edit() {
        let f = Flow::upgrade(
            json!({"id":"a","repo":"o/r","source":"prs","on":true,"economy":{"compact":true}}),
        )
        .unwrap();
        assert_eq!(f.economy.profile, "balanced");
        let mut input = json!(f);
        input["repo"] = json!("other/name");
        input["on"] = json!(false);
        input["limits"]["slots"] = json!("3");
        assert_eq!(f.edit(input.clone()).unwrap(), f);
        for (path, value) in [
            ("/limits/slots", json!(99)),
            ("/base", json!("../x")),
            ("/then/merge", json!("now")),
            ("/writer/model", json!("--flag")),
            ("/limits/dailyUsd", json!(10)),
            ("/steps", json!([])),
        ] {
            let mut bad = input.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(f.edit(bad).is_err(), "{path}");
        }
        input["review"]["bots"] = json!(["@Example[bot]", "example"]);
        assert_eq!(f.edit(input).unwrap().review.bots, vec!["example"]);
        assert_eq!(f.steps[0].family(), "gpt");
        assert_eq!(f.writer.family(), "claude");
        assert!(!valid_repo("owner/.."));
    }
}
