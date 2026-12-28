//! Pure, ordered rules. Dispatch and the UI both ask the same question about the same revision.
use crate::model::*;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub marks: HashSet<String>,
    pub manual: bool,
    pub fixes: usize,
    pub finished: bool,
    pub hold: Option<String>,
    pub now: i64,
}
impl Facts {
    pub fn has(&self, mark: &str) -> bool {
        self.marks.contains(mark)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Wait,
    Ci,
    Queue,
    Review,
    Build,
    Findings,
    Patch,
    Ready,
    Human,
    Done,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    Findings,
    Threads,
    Ci,
    Conflict,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Action {
    Review { step: Step },
    Fix { why: Reason },
    Build,
    Merge,
    Post,
    Push,
    Open,
}

impl Action {
    pub fn write(&self) -> Option<&'static str> {
        match self {
            Self::Merge => Some("merge"),
            Self::Post => Some("post"),
            Self::Push => Some("push"),
            Self::Open => Some("open"),
            _ => None,
        }
    }
    pub fn step(&self, f: &Flow) -> Option<Step> {
        match self {
            Self::Review { step } => Some(step.clone()),
            Self::Fix { .. } | Self::Build => Some(Step {
                name: if *self == Self::Build { BUILD } else { FIX }.into(),
                ..f.writer.clone()
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Decision {
    pub stage: Stage,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    pub done: usize,
    pub failures: usize,
}
impl Decision {
    pub fn mine(&self) -> bool {
        matches!(
            self.stage,
            Stage::Ready | Stage::Patch | Stage::Findings | Stage::Human
        ) && self.action.is_none()
    }
    fn with(mut self, action: Action) -> Self {
        self.action = Some(action);
        self
    }
}

fn check_names(checks: &[Check], kind: &str, required: &[String]) -> String {
    checks
        .iter()
        .filter(|c| {
            c.state == kind
                && (required.is_empty()
                    || required.contains(&c.name)
                    || c.name == "more than 100 checks")
        })
        .take(3)
        .map(|c| c.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}
pub fn ci_state(checks: &[Check], required: &[String]) -> (&'static str, String) {
    let failed = check_names(checks, "fail", &[]);
    if !failed.is_empty() {
        return ("fail", failed);
    }
    let missing = required
        .iter()
        .filter(|n| !checks.iter().any(|c| c.name == **n))
        .cloned()
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        return ("pending", format!("{} not started", missing.join(", ")));
    }
    if checks.is_empty() {
        return ("none", String::new());
    }
    let pending = check_names(checks, "pending", required);
    if !pending.is_empty() {
        ("pending", pending)
    } else {
        ("ok", String::new())
    }
}

fn passed(item: &Item, runs: &[Run], step: &Step, first: bool) -> bool {
    runs.iter().any(|r| {
        r.pass == step.name
            && r.status == "done"
            && r.verdict.as_ref().is_some_and(|v| {
                v.verdict == "approve"
                    && (!first
                        || item
                            .bot_threads
                            .iter()
                            .all(|t| v.bot.iter().any(|b| b.id == t.id)))
            })
    })
}

pub fn fix_patch(runs: &[Run]) -> Option<(&Run, &Work)> {
    runs.iter()
        .rev()
        .filter(|r| r.pass == FIX && r.status == "done")
        .find_map(|r| {
            r.out
                .as_ref()
                .filter(|w| w.commit.is_some())
                .map(|w| (r, w))
        })
}

use Stage::*;
struct Rules<'a> {
    item: &'a Item,
    runs: &'a [Run],
    flow: &'a Flow,
    facts: &'a Facts,
    done: usize,
    failures: usize,
    next: Option<&'a Step>,
}

pub fn decide(item: &Item, runs: &[Run], flow: &Flow, facts: &Facts) -> Decision {
    let mut rules = Rules {
        item,
        runs,
        flow,
        facts,
        done: 0,
        next: None,
        failures: runs.iter().filter(|r| r.status == "failed").count(),
    };
    for (n, step) in flow.steps.iter().enumerate() {
        if passed(item, runs, step, n == 0) {
            rules.done += 1;
        } else {
            rules.next.get_or_insert(step);
        }
    }
    // Neither a later approval nor a click overrides an unresolved objection.
    let mut decision = rules
        .status()
        .or_else(|| rules.filters())
        .or_else(|| {
            if flow.pr() {
                rules.pull_request()
            } else {
                rules.build()
            }
        })
        .or_else(|| rules.objections())
        .or_else(|| rules.review())
        .unwrap_or_else(|| {
            if flow.pr() {
                rules.merge()
            } else {
                rules.open()
            }
        });
    if facts.manual
        && let Some(write) = decision.action.as_ref().and_then(Action::write)
        && (!flow.on || !facts.has(write))
    {
        decision.action = None;
        if !flow.on {
            decision.reason = "Start the workflow to approve GitHub actions.".into();
        } else if decision.stage != Stage::Findings {
            decision.reason = "Personal session · Waiting for your approval".into();
        }
    }
    decision
}

fn summary<'a>(run: &'a Run, fallback: &'a str) -> &'a str {
    run.out
        .as_ref()
        .map(|o| o.summary.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
}

impl Rules<'_> {
    fn at(&self, stage: Stage, reason: impl Into<String>) -> Decision {
        Decision {
            stage,
            reason: reason.into(),
            action: None,
            done: self.done,
            failures: self.failures,
        }
    }
    fn refused(&self, pass: &str) -> Option<&str> {
        self.runs
            .iter()
            .rev()
            .find(|r| r.status == "failed" && r.pass == pass)
            .map(|r| r.error.as_deref().unwrap_or("failed repeatedly"))
    }
    fn exhausted(&self, pass: &str) -> Option<Decision> {
        let all: Vec<_> = self
            .runs
            .iter()
            .filter(|r| r.status == "failed" && r.pass == pass)
            .collect();
        let cap = all
            .iter()
            .filter_map(|r| r.error.as_deref())
            .find(|e| e.starts_with("Run token limit reached"));
        if cap.is_none()
            && all.len() < 5
            && all
                .iter()
                .filter(|r| r.fail_kind.as_deref() == Some("agent"))
                .count()
                < 2
        {
            return None;
        }
        let reason = cap
            .or_else(|| self.refused(pass))
            .unwrap_or("failed repeatedly");
        Some(self.at(Human, format!("{}: {reason}", label(pass))))
    }
    fn fix(&self, why: Reason, auto: bool, mut otherwise: Decision) -> Decision {
        if self.facts.has("nofix") || !(auto || self.facts.has("fix")) {
            return otherwise;
        }
        if self.flow.pr() && !self.item.can_push {
            otherwise
                .reason
                .push_str(", no write access to this branch");
            return otherwise;
        }
        self.fix_limit()
            .unwrap_or_else(|| self.at(Queue, FIX).with(Action::Fix { why }))
    }
    fn fix_limit(&self) -> Option<Decision> {
        if let Some(r) = self.runs.iter().find(|r| {
            r.pass == FIX && r.status == "done" && r.out.as_ref().is_none_or(|o| o.commit.is_none())
        }) {
            return Some(self.at(Human, summary(r, "The fix agent found nothing to change")));
        }
        if !self.facts.has("fix") && self.facts.fixes >= self.flow.then.rounds {
            return Some(self.at(
                Human,
                format!("Still unresolved after {} fix rounds", self.facts.fixes),
            ));
        }
        self.exhausted(FIX)
    }
    fn status(&self) -> Option<Decision> {
        if self.facts.finished {
            return Some(self.at(Done, "PR opened"));
        }
        if let Some(r) = self.runs.iter().find(|r| r.status == "running") {
            return Some(self.at(
                if matches!(r.pass.as_str(), FIX | BUILD) {
                    Build
                } else {
                    Review
                },
                label(&r.pass),
            ));
        }
        self.facts
            .has("skip")
            .then(|| self.at(Wait, "Skipped by you"))
    }
    fn filters(&self) -> Option<Decision> {
        if self.flow.source == Source::Tasks {
            return None;
        }
        let c = &self.flow.conditions;
        let i = self.item;
        if let Some(l) = i.labels.iter().find(|l| c.block_labels.contains(l)) {
            return Some(self.at(Wait, format!("Label {l}")));
        }
        if !c.only_labels.is_empty() && !i.labels.iter().any(|l| c.only_labels.contains(l)) {
            return Some(self.at(Wait, "No matching label"));
        }
        if !c.only_authors.is_empty() && !c.only_authors.contains(&i.author) {
            return Some(self.at(Wait, "Author not selected"));
        }
        None
    }
    fn pull_request(&self) -> Option<Decision> {
        let c = &self.flow.conditions;
        let i = self.item;
        if c.skip_drafts && i.draft {
            return Some(self.at(Wait, "Draft"));
        }
        if c.max_lines > 0 && i.lines > c.max_lines {
            return Some(self.at(Wait, format!("Over {} lines", c.max_lines)));
        }
        if let Some((_, patch)) = fix_patch(self.runs) {
            return Some(self.push(patch));
        }
        self.feedback().or_else(|| self.ci())
    }
    fn feedback(&self) -> Option<Decision> {
        let i = self.item;
        if !i.human_threads.is_empty() {
            return Some(self.fix(
                Reason::Threads,
                false,
                self.at(Wait, "Open human review threads"),
            ));
        }
        if i.human_changes {
            return Some(self.at(Wait, "Changes requested by a reviewer"));
        }
        if i.mergeable == "CONFLICTING" {
            return Some(self.fix(
                Reason::Conflict,
                self.flow.then.conflict == "fix",
                self.at(Wait, "Merge conflict"),
            ));
        }
        None
    }
    fn push(&self, patch: &Work) -> Decision {
        let i = self.item;
        if patch.pushed {
            return self.at(Ci, "Fix pushed, GitHub is updating the PR");
        }
        if !i.can_push {
            return self.at(Human, "No write access to this branch");
        }
        let push = self.at(Patch, "Pushing").with(Action::Push);
        if self.facts.has("push") {
            return push;
        }
        if let Some(err) = self.refused("push") {
            return self.at(Patch, format!("Push rejected: {err}"));
        }
        if self.confirm_push(patch) {
            return self.at(
                Patch,
                "Sensitive path or human review. Confirmation required.",
            );
        }
        if self.flow.then.push == "auto" {
            push
        } else {
            self.at(Patch, "Fix awaiting your approval")
        }
    }
    fn confirm_push(&self, patch: &Work) -> bool {
        let i = self.item;
        patch.sensitive
            || i.sensitive
            || !i.human_threads.is_empty()
            || i.human_changes
            || patch.files.iter().any(|p| self.flow.sensitive(p))
    }
    fn ci(&self) -> Option<Decision> {
        let c = &self.flow.conditions;
        if !c.ci {
            return None;
        }
        let (state, detail) = ci_state(&self.item.checks, &c.required_checks);
        Some(match state {
            "none" => self.at(Wait, "No CI results"),
            "fail" => self.fix(
                Reason::Ci,
                self.flow.then.ci == "fix",
                self.at(Wait, "CI failed"),
            ),
            "pending" if self.facts.now - self.item.head_seen > 3_600_000 => {
                self.at(Wait, "CI has been stuck for over an hour")
            }
            "pending" => self.at(Ci, detail),
            _ => return None,
        })
    }
    fn issue_hold(&self) -> Option<&'static str> {
        if self.flow.source != Source::Issues {
            return None;
        }
        if self.item.linked_pr.is_some() {
            return Some("Already has an open PR");
        }
        if self.facts.has("pick") || !self.item.head.starts_with("new:") {
            return None;
        }
        let c = &self.flow.conditions;
        if c.skip_assigned && self.item.assigned {
            return Some("Already assigned");
        }
        c.pick.then_some("Select manually")
    }
    fn build(&self) -> Option<Decision> {
        if let Some(why) = self.issue_hold() {
            return Some(self.at(Wait, why));
        }
        if !self.item.head.starts_with("new:") {
            return None;
        }
        if let Some(r) = self
            .runs
            .iter()
            .find(|r| r.status == "done" && r.pass == BUILD)
        {
            return Some(self.at(Human, summary(r, "The agent needs more information")));
        }
        self.exhausted(BUILD)
            .or_else(|| Some(self.at(Queue, label(BUILD)).with(Action::Build)))
    }
    fn objections(&self) -> Option<Decision> {
        let v = self
            .runs
            .iter()
            .filter(|r| r.status == "done")
            .filter_map(|r| r.verdict.as_ref())
            .find(|v| v.verdict != "approve")?;
        if v.verdict != "changes" {
            return Some(self.at(Human, &v.summary));
        }
        let n = v.findings.len() + v.rules.iter().filter(|r| r.status == "violated").count();
        let reason = format!("{n} finding{}", if n == 1 { "" } else { "s" });
        Some(if self.flow.pr() {
            self.findings(reason)
        } else {
            self.fix(Reason::Findings, true, self.at(Human, reason))
        })
    }
    fn findings(&self, reason: String) -> Decision {
        let posted = self.facts.has("posted");
        if self.facts.has("post") && !posted {
            return self.at(Findings, "Posting").with(Action::Post);
        }
        if posted && !self.facts.has("fix") {
            return self.at(Wait, "Findings posted, waiting for the author");
        }
        if let Some(err) = self.refused("post") {
            let check = self.at(
                Findings,
                format!("Check GitHub before posting again: {err}"),
            );
            return self.fix(Reason::Findings, false, check);
        }
        let mut d = self.at(Findings, reason);
        if self.flow.then.findings == "auto" && !posted {
            d = d.with(Action::Post);
        }
        self.fix(Reason::Findings, self.flow.then.findings == "fix", d)
    }
    fn approved(&self) -> bool {
        self.item.bot == "approved" && self.item.bot_threads.is_empty()
    }
    fn review(&self) -> Option<Decision> {
        let i = self.item;
        if i.bot_threads.is_empty() && i.bot == "changes" {
            return Some(self.at(Wait, "Open bot findings"));
        }
        if !i.bot_threads.is_empty() && !self.flow.review.judge_bot {
            return Some(self.fix(
                Reason::Threads,
                self.flow.then.findings == "fix",
                self.at(Wait, "Open bot findings"),
            ));
        }
        if self.approved() && self.flow.review.use_bot {
            return None;
        }
        if self.flow.steps.is_empty() {
            return Some(self.at(Wait, "Waiting for bot approval"));
        }
        self.next.map(|step| self.next_review(step))
    }
    fn next_review(&self, step: &Step) -> Decision {
        let min = self.flow.economy.quiet_min;
        if self.flow.pr() && min > 0 && self.facts.now < self.item.head_seen + min * 60_000 {
            return self.at(
                Wait,
                format!("Waiting {min} min for more commits or bot approval"),
            );
        }
        self.exhausted(&step.name).unwrap_or_else(|| {
            self.at(Queue, &step.name)
                .with(Action::Review { step: step.clone() })
        })
    }
    fn open(&self) -> Decision {
        if !self.facts.has("open") {
            if let Some(err) = self.refused("open") {
                return self.at(Ready, format!("Failed to open PR: {err}"));
            }
            if self.flow.then.open != "auto" {
                return self.at(Ready, "All steps passed");
            }
            if self.item.sensitive {
                return self.at(Ready, "Sensitive path. Confirmation required.");
            }
        }
        self.at(Ready, "Opening PR").with(Action::Open)
    }
    fn merge_hold(&self) -> Option<String> {
        if let Some(err) = self.refused("merge") {
            return Some(format!("Merge rejected: {err}"));
        }
        if self.flow.then.merge != "auto" {
            let source = if self.flow.review.use_bot && self.approved() {
                "Approved by bot"
            } else {
                "All steps passed"
            };
            return Some(source.into());
        }
        if self.item.sensitive {
            return Some("Sensitive path. Confirmation required.".into());
        }
        if self.flow.then.auto_needs_bot && !self.approved() {
            return Some("No bot approval. Confirmation required.".into());
        }
        self.facts
            .hold
            .as_ref()
            .map(|reason| format!("Automation paused: {reason}"))
    }
    fn merge(&self) -> Decision {
        if !self.facts.has("merge")
            && let Some(reason) = self.merge_hold()
        {
            return self.at(Ready, reason);
        }
        self.at(
            Ready,
            if self.item.mergeable == "UNKNOWN" {
                "GitHub is checking for conflicts"
            } else {
                "Merging"
            },
        )
        .with(Action::Merge)
    }
}

pub fn can(i: &Item, runs: &[Run], f: &Flow, facts: &Facts) -> Value {
    let d = decide(i, runs, f, facts);
    let mut result = json!({"skip":!facts.has("skip") && !facts.finished && !runs.iter().any(|r|r.status=="running")});
    for m in ["merge", "push", "open", "post", "fix", "pick"] {
        let mut next = facts.clone();
        if m == "fix" {
            next.marks.remove("nofix");
        }
        next.marks.insert(m.into());
        let a = decide(i, runs, f, &next).action;
        result[m] = json!(
            a != d.action
                && a.as_ref().is_some_and(|v| v.write() == Some(m)
                    || matches!(
                        (v, m),
                        (Action::Fix { .. }, "fix") | (Action::Build, "pick")
                    ))
        );
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pr() -> (Flow, Item, Facts) {
        let f = Flow::new("f", Source::Prs, "o/r");
        let i = Item {
            can_push: true,
            checks: vec![Check {
                name: "build".into(),
                state: "ok".into(),
                job: None,
            }],
            ..Default::default()
        };
        (f, i, Facts::default())
    }
    fn run(s: &str, v: &str) -> Run {
        Run {
            pass: s.into(),
            status: "done".into(),
            verdict: Some(Verdict {
                verdict: v.into(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }
    #[test]
    fn objections_override_approval() {
        let (mut f, mut i, mut x) = pr();
        f.then.merge = "auto".into();
        i.bot = "approved".into();
        assert_eq!(decide(&i, &[], &f, &x).action, Some(Action::Merge));
        x.marks.insert("merge".into());
        assert_eq!(
            decide(&i, &[run("Review", "changes")], &f, &x).stage,
            Stage::Findings
        );
        i.bot_threads.push(Thread {
            id: "new".into(),
            ..Default::default()
        });
        let all = [run("Review", "approve"), run("Security", "approve")];
        assert!(matches!(
            decide(&i, &all, &f, &x).action,
            Some(Action::Review { .. })
        ));
        f.review.judge_bot = false;
        assert_eq!(decide(&i, &all, &f, &x).stage, Stage::Wait);
        i.bot_threads.clear();
        i.human_changes = true;
        assert!(decide(&i, &all, &f, &x).action.is_none());
    }
    #[test]
    fn a_fix_request_never_retries_a_comment_when_push_access_disappears() {
        let (mut f, mut i, mut x) = pr();
        f.then.findings = "auto".into();
        let runs = [
            run("Review", "changes"),
            Run {
                pass: "post".into(),
                status: "failed".into(),
                error: Some("timeout".into()),
                ..Default::default()
            },
        ];
        assert!(decide(&i, &runs, &f, &x).action.is_none());
        x.marks.insert("fix".into());
        assert!(matches!(
            decide(&i, &runs, &f, &x).action,
            Some(Action::Fix { .. })
        ));
        i.can_push = false;
        assert!(decide(&i, &runs, &f, &x).action.is_none());
        x.marks.insert("post".into());
        assert_eq!(decide(&i, &runs, &f, &x).action, Some(Action::Post));
        x.marks.insert("posted".into());
        assert!(decide(&i, &runs, &f, &x).action.is_none());
    }
    #[test]
    fn auto_merge_gates() {
        let (mut f, mut i, mut x) = pr();
        let all = [run("Review", "approve"), run("Security", "approve")];
        f.then.merge = "auto".into();
        assert!(decide(&i, &all, &f, &x).action.is_none());
        f.then.auto_needs_bot = false;
        assert_eq!(decide(&i, &all, &f, &x).action, Some(Action::Merge));
        i.sensitive = true;
        assert!(decide(&i, &all, &f, &x).action.is_none());
        i.sensitive = false;
        x.hold = Some("Default branch CI failed".into());
        assert!(decide(&i, &all, &f, &x).action.is_none());
        assert_eq!(can(&i, &all, &f, &x)["merge"], true);
        f.conditions.required_checks.push("missing".into());
        assert_eq!(decide(&i, &all, &f, &x).stage, Stage::Ci);
        x.now = 3_600_001;
        assert_eq!(decide(&i, &all, &f, &x).stage, Stage::Wait);
    }
    #[test]
    fn manual_human_feedback_and_retry_limits() {
        let (mut f, mut i, mut x) = pr();
        f.then.ci = "fix".into();
        i.checks[0].state = "fail".into();
        assert_eq!(
            decide(&i, &[], &f, &x).action,
            Some(Action::Fix { why: Reason::Ci })
        );
        x.fixes = 3;
        assert_eq!(decide(&i, &[], &f, &x).stage, Stage::Human);
        i.human_threads.push(Thread::default());
        assert_eq!(decide(&i, &[], &f, &x).stage, Stage::Wait);
        x.marks.insert("fix".into());
        assert_eq!(
            decide(&i, &[], &f, &x).action,
            Some(Action::Fix {
                why: Reason::Threads
            })
        );
        let mut failed = Run {
            pass: FIX.into(),
            status: "failed".into(),
            fail_kind: Some("infra".into()),
            ..Default::default()
        };
        assert_eq!(
            decide(&i, &vec![failed.clone(); 2], &f, &x).stage,
            Stage::Queue
        );
        assert_eq!(
            decide(&i, &vec![failed.clone(); 5], &f, &x).stage,
            Stage::Human
        );
        failed.fail_kind = Some("agent".into());
        assert_eq!(
            decide(&i, &vec![failed.clone(); 2], &f, &x).stage,
            Stage::Human
        );
        failed.error = Some("Run token limit reached".into());
        assert_eq!(decide(&i, &[failed], &f, &x).stage, Stage::Human);
    }
}
