use super::*;
use crate::{
    agent::{Beat, Request},
    assignment::{Assignment, plain, points},
    workspace::Prepared,
};

fn agent_error(error: anyhow::Error) -> anyhow::Error {
    if error.is::<Fault>() {
        return error;
    }
    Fault::Agent(message(&error)).into()
}

impl Engine {
    pub(super) fn start_agent(
        self: &Arc<Self>,
        s: &mut State,
        f: &Flow,
        i: &Item,
        a: &Action,
        step: Step,
    ) -> Result<()> {
        let primary = a.step(f).unwrap();
        if step.model != primary.model {
            s.db.event(
                "warn",
                &format!("Fallback model: {} for {}", step.model, primary.model),
                Some(&f.id),
                Some(i.number),
            )?;
        }
        let id = s.db.start_run(i, &step.name, &step.model)?;
        let cancel = Cancel::default();
        s.jobs.insert(
            id,
            Job {
                flow: f.id.clone(),
                number: i.number,
                cancel: cancel.clone(),
                output: VecDeque::new(),
            },
        );
        let order = Order {
            flow: f.clone(),
            item: i.clone(),
            action: a.clone(),
            step,
            id,
            cancel,
        };
        let me = self.clone();
        let result = thread::Builder::new()
            .name(format!("agent-{id}"))
            .spawn(move || {
                let result = guarded(|| me.work(&order));
                me.ws.cleanup(id);
                let mut s = me.state();
                s.jobs.remove(&id);
                if let Err(e) = s.complete(&order, result) {
                    let _ = s.db.void(id);
                    let _ = s.db.event(
                        "error",
                        &message(&e),
                        Some(&order.flow.id),
                        Some(order.item.number),
                    );
                }
                let _ = s.finish_drain(&order.flow.id);
            });
        if let Err(e) = result {
            s.jobs.remove(&id);
            s.db.void(id)?;
            return Err(e.into());
        }
        Ok(())
    }

    fn refresh_order(&self, o: &Order) -> Result<(Item, Vec<Run>)> {
        let (f, old) = (&o.flow, &o.item);
        o.cancel.check()?;
        let cached = f.pr() && self.gh.budget(&f.repo).pause(Pool::Graph).is_some();
        let current = if cached {
            None
        } else {
            Some(self.fetch(f, old.number)?)
        };
        let mut s = self.state();
        o.cancel.check()?;
        let item = if let Some(current) = current {
            s.refresh(f, old.number, current)?
        } else {
            let body = s.cached(f, old, &o.action).ok_or(Fault::Moved)?.to_owned();
            Item {
                body,
                ..old.clone()
            }
        };
        let runs = s.confirm(f, old, &item, &o.action, Some(o.id))?;
        Ok((item, runs))
    }

    fn needs_input(&self, id: i64, write: bool, summary: String) -> Result<()> {
        let s = self.state();
        if write {
            s.db.finish(
                id,
                None,
                Some(&Work {
                    status: "human".into(),
                    summary,
                    ..Default::default()
                }),
            )
        } else {
            s.db.finish(
                id,
                Some(&Verdict {
                    verdict: "human".into(),
                    summary,
                    ..Default::default()
                }),
                None,
            )
        }
    }
    fn work(&self, o: &Order) -> Result<()> {
        let (f, id, step, cancel) = (&o.flow, o.id, &o.step, &o.cancel);
        let (item, runs) = self.refresh_order(o)?;
        let fixing = matches!(o.action, Action::Fix { .. });
        let write = !matches!(o.action, Action::Review { .. });
        let progress = |label: &str| {
            let _ = self.state().db.progress(id, Some(label), None, None, None);
        };
        let mut w = self.ws.prepare(
            &item,
            f,
            id,
            fixing && item.mergeable == "CONFLICTING",
            cancel,
            &progress,
        )?;
        cancel.check()?;
        if let Some(summary) = blocked_diff(&w, f.limits.max_diff_kb) {
            return self.needs_input(id, write, summary);
        }
        let points = if fixing {
            points(self.gh.as_ref(), &item, &runs, &w)?
        } else {
            Vec::new()
        };
        let first_review = !write && f.steps.first().is_some_and(|s| s.name == step.name);
        if first_review {
            self.delta(o, &item, &mut w)?;
        }
        let task = Assignment {
            flow: f,
            item: &item,
            step,
            workspace: &w,
            points: &points,
            bots: if first_review { &item.bot_threads } else { &[] },
        };
        let raw = self.run_agent(o, &task, write)?;
        cancel.check()?;
        progress("Checking the result");
        if write {
            self.finish_work(o, &task, raw)
        } else {
            self.finish_review(o, &task, raw)
        }
    }

    fn run_agent(&self, o: &Order, task: &Assignment<'_>, write: bool) -> Result<Value> {
        let (f, step, item) = (&o.flow, &o.step, task.item);
        let prompt = task.prompt(write);
        {
            let s = self.state();
            o.cancel.check()?;
            if s.blocked(&step.model).is_some() || s.budget(f)?.is_some() {
                bail!(Fault::Stopped);
            }
            let latest = s.db.item(&f.id, item.number)?.ok_or(Fault::Moved)?;
            s.confirm(f, item, &latest, &o.action, Some(o.id))?;
            let label = if o.action == Action::Build {
                "Reading the task"
            } else {
                "Reading the diff"
            };
            s.db.progress(o.id, Some(label), None, None, None)?;
        }
        let request = Request {
            step,
            prompt: &prompt,
            dir: &task.workspace.dir,
            limits: &f.limits,
            write,
        };
        self.agent.run(request, &o.cancel, &mut |event| {
            self.state().heartbeat(o, task.workspace, event)
        })
    }
    fn finish_work(&self, o: &Order, task: &Assignment<'_>, raw: Value) -> Result<()> {
        let mut out = task.work(raw).map_err(agent_error)?;
        if out.status == "done" {
            self.commit(o, task, &mut out)?;
        }
        let s = self.state();
        o.cancel.check()?;
        s.db.tx(|| {
            s.db.finish(o.id, None, Some(&out))?;
            if let Some(head) = &out.commit
                && !o.flow.pr()
            {
                s.db.adopt(task.item, head, out.sensitive)?;
            }
            let n = out.files.len();
            let (level, result) = if out.commit.is_some() {
                (
                    "ok",
                    format!("{n} file{} changed", if n == 1 { "" } else { "s" }),
                )
            } else {
                ("warn", "needs your attention".into())
            };
            s.db.event(
                level,
                &format!("{}: {result}", label(&o.step.name)),
                Some(&o.flow.id),
                Some(task.item.number),
            )
        })
    }
    fn finish_review(&self, o: &Order, task: &Assignment<'_>, raw: Value) -> Result<()> {
        let verdict = task.review(raw).map_err(agent_error)?;
        let (level, text) = match verdict.verdict.as_str() {
            "approve" => ("ok", "passed"),
            "changes" => ("warn", "Findings"),
            _ => ("warn", "needs your attention"),
        };
        let s = self.state();
        o.cancel.check()?;
        s.db.tx(|| {
            s.db.finish(o.id, Some(&verdict), None)?;
            s.db.event(
                level,
                &format!("{}: {text}", label(&o.step.name)),
                Some(&o.flow.id),
                Some(task.item.number),
            )
        })
    }
    fn commit(&self, o: &Order, t: &Assignment<'_>, out: &mut Work) -> Result<()> {
        let who = self.gh.identity()?;
        ensure!(
            !who.name.contains(['\n', '\r']) && !who.email.contains(['\n', '\r']),
            "Invalid Git identity"
        );
        let mut parts = vec![plain(&out.title)];
        if !out.summary.is_empty() {
            parts.push(plain(&out.summary));
        }
        if t.flow.commit.signoff {
            parts.push(format!("Signed-off-by: {} <{}>", who.name, who.email));
        }
        let message = parts.join("\n\n") + "\n";
        o.cancel.check()?;
        if let Some(c) = self
            .ws
            .commit(&t.item.repo, o.id, t.workspace, &message, &who, &o.cancel)
            .map_err(agent_error)?
        {
            out.commit = Some(c.sha);
            out.from = Some(t.workspace.tree.clone());
            out.sensitive = c.files.iter().any(|p| t.flow.sensitive(p));
            out.files = c.files;
        } else if t.points.is_empty() || out.addressed.iter().any(|a| a.status == "fixed") {
            bail!(Fault::Agent(
                "Agent reported success but changed nothing".into()
            ));
        }
        Ok(())
    }
    fn delta(&self, o: &Order, item: &Item, w: &mut Prepared) -> Result<()> {
        let (flow, step) = (&o.flow, &o.step);
        if !flow.economy.delta
            || w.base_sha.is_empty()
            || !routine_change(item)
            || item.bot == "changes"
            || security(step)
        {
            return Ok(());
        }
        let history = self.state().db.history(&flow.id, item.number)?;
        let task = Assignment {
            flow,
            item,
            step,
            workspace: w,
            points: &[],
            bots: &[],
        };
        let Some(from) = approved_parent(&task, &history) else {
            return Ok(());
        };
        let Ok(patch) = self.ws.patch(&item.repo, from, &item.head) else {
            return Ok(());
        };
        if !smaller_text_diff(&patch, w.shown_diff()) {
            return Ok(());
        }
        w.compact = Some(patch);
        w.delta_from = Some(from.into());
        self.state().db.event(
            "info",
            &format!("Delta review since {}", shorten(from, 8)),
            Some(&flow.id),
            Some(item.number),
        )
    }
}

fn blocked_diff(w: &Prepared, limit: usize) -> Option<String> {
    let kb = (w.diff.len() + 512) / 1024;
    w.blocked.clone().or_else(|| {
        (limit > 0 && kb > limit).then(|| {
            format!("Diff size: {kb} KB. Too large to process in full (limit {limit} KB).")
        })
    })
}
fn smaller_text_diff(patch: &str, full: &str) -> bool {
    !patch.is_empty()
        && patch.len() + 300 < full.len()
        && !patch.contains("Binary files")
        && !patch.contains("GIT binary patch")
}
fn approved_parent<'a>(task: &Assignment<'_>, history: &'a [Run]) -> Option<&'a str> {
    let head = &task.item.head;
    let fix = history.iter().find(|r| {
        r.pass == FIX
            && r.status == "done"
            && r.out
                .as_ref()
                .is_some_and(|v| v.commit.as_ref() == Some(head) && !v.sensitive)
    })?;
    if &fix.head == head {
        return None;
    }
    let prev = history
        .iter()
        .find(|r| r.head == fix.head && r.status == "done" && r.pass == task.step.name)?;
    let verdict = prev.verdict.as_ref()?;
    (verdict.verdict == "approve" && verdict.baseline.as_ref()? == &task.baseline())
        .then_some(&fix.head)
}

impl Job {
    fn record(&mut self, text: &str) {
        let text = shorten(text, 240);
        if self.output.back() == Some(&text) {
            return;
        }
        if self.output.len() >= 12 {
            self.output.pop_front();
        }
        self.output.push_back(text);
    }
}
impl State {
    fn heartbeat(&mut self, o: &Order, w: &Prepared, event: Beat) -> Result<()> {
        match event {
            Beat::Started(pid) => self.db.started(o.id, pid, w.saved()),
            Beat::Progress(text, usage) => {
                if let Some(text) = text
                    && let Some(j) = self.jobs.get_mut(&o.id)
                {
                    j.record(text);
                }
                let usd = usage
                    .usd
                    .or_else(|| o.step.rate.map(|p| p * usage.tokens as f64 / 1e6));
                self.db
                    .progress(o.id, text, Some(usage.tokens), usd, Some(usage.cached))?;
                let cap = match (&*o.flow.economy.profile, o.flow.economy.per_run) {
                    ("economy", 0) => 150_000,
                    (_, n) => n,
                };
                if cap > 0 && usage.tokens >= cap {
                    bail!(Fault::Agent(format!(
                        "Run token limit reached ({cap}). Review the limit before retrying."
                    )));
                }
                o.cancel.check()
            }
        }
    }
    fn complete(&mut self, o: &Order, result: Result<()>) -> Result<()> {
        let model = &o.step.model;
        let Err(e) = result else {
            if self.blocked(model).is_none() {
                self.pause.remove(model);
            }
            return Ok(());
        };
        if o.cancel.stopped()
            || matches!(
                e.downcast_ref::<Fault>(),
                Some(Fault::Moved | Fault::Throttled(_) | Fault::Stopped)
            )
        {
            if matches!(e.downcast_ref::<Fault>(), Some(Fault::Moved))
                && let Some(s) = self.scans.get_mut(&o.flow.id)
            {
                s.descriptions.remove(&o.item.number);
            }
            return self.db.void(o.id);
        }
        let agent = matches!(e.downcast_ref::<Fault>(), Some(Fault::Agent(_)));
        let why = message(&e);
        self.db
            .failed(o.id, if agent { "agent" } else { "infra" }, &why)?;
        self.db.event(
            "error",
            &format!("{}: {why}", label(&o.step.name)),
            Some(&o.flow.id),
            Some(o.item.number),
        )?;
        if !agent {
            self.backoff(model, why);
        }
        Ok(())
    }
    fn backoff(&mut self, model: &str, why: String) {
        if self.blocked(model).is_some() {
            return;
        }
        let count = self.pause.get(model).map_or(1, |p| (p.count + 1).min(6));
        let text = why.to_lowercase();
        let quota = [
            "usage limit",
            "quota exceeded",
            "insufficient_quota",
            "hit your",
        ]
        .iter()
        .any(|s| text.contains(s));
        let minutes = (1_i64 << count).clamp(if quota { 30 } else { 0 }, 60);
        self.pause.insert(
            model.into(),
            Pause {
                count,
                why,
                until: now() + minutes * 60_000,
            },
        );
    }
}
