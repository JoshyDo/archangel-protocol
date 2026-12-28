//! One scheduler per data directory. Slow Git, GitHub and CLI work happens outside the state lock.
use crate::{
    Fault,
    agent::Agent,
    budget::Pool,
    clock_text,
    decide::{Action, ci_state, decide},
    github::{self, Current, GitHub, Scan},
    model::*,
    now,
    process::{self, Cancel},
    shorten,
    store::{Entry, Store},
    workspace::Workspace,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

mod publish;
#[cfg(test)]
mod tests;
mod worker;

struct Job {
    flow: String,
    number: i64,
    cancel: Cancel,
    output: VecDeque<String>,
}
struct Pause {
    until: i64,
    count: u32,
    why: String,
}
#[derive(Default)]
struct ScanState {
    at: i64,
    cost: i64,
    choices: Option<Value>,
    descriptions: HashMap<i64, (String, String)>,
    // Keep individual refreshes that finished after the paginated scan began.
    pending: Option<HashSet<i64>>,
}
pub(crate) struct State {
    pub db: Store,
    jobs: HashMap<i64, Job>,
    writing: Option<Job>,
    scans: HashMap<String, ScanState>,
    draining: HashSet<String>,
    pause: HashMap<String, Pause>,
    later: HashMap<(String, i64), i64>,
    turn: usize,
    pub beat: i64,
    closed: bool,
}

pub struct Engine {
    inner: Mutex<State>,
    pub(crate) gh: Arc<dyn GitHub>,
    pub(crate) ws: Arc<dyn Workspace>,
    agent: Arc<dyn Agent>,
}

struct Order {
    flow: Flow,
    item: Item,
    action: Action,
    step: Step,
    id: i64,
    cancel: Cancel,
}

fn guarded<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .unwrap_or_else(|_| anyhow::bail!("Worker terminated unexpectedly"))
}
fn security(step: &Step) -> bool {
    let s = step.name.to_lowercase();
    s.contains("security") || s.contains("sicherheit")
}
fn routine_change(i: &Item) -> bool {
    !i.sensitive && i.bot_threads.is_empty() && i.human_threads.is_empty() && !i.human_changes
}
fn cheaper_review(f: &Flow, i: &Item, a: &Action, s: &Step) -> bool {
    f.economy.profile == "economy"
        && matches!(a, Action::Review { .. })
        && f.steps.first() == Some(s)
        && (1..=50).contains(&i.lines)
        && routine_change(i)
        && !security(s)
        && s.fallback_rate
            .zip(s.rate)
            .is_some_and(|(cheap, primary)| cheap > 0. && cheap < primary)
}
fn queue(rows: &[Entry]) -> Vec<&Entry> {
    let mut list = rows
        .iter()
        .filter(|r| {
            r.decision
                .action
                .as_ref()
                .is_some_and(|a| a.write().is_none())
        })
        .collect::<Vec<_>>();
    list.sort_unstable_by_key(|r| {
        let d = &r.decision;
        (
            d.failures,
            !matches!(d.action, Some(Action::Fix { .. })),
            std::cmp::Reverse(d.done),
            !r.item.bot_threads.is_empty(),
            r.item.lines,
            r.item.number,
        )
    });
    list
}
fn write_pass(s: &str) -> bool {
    matches!(s, "merge" | "push" | "post" | "open")
}
fn message(e: &anyhow::Error) -> String {
    shorten(&e.to_string(), 300)
}
fn throttled(e: &anyhow::Error) -> bool {
    matches!(e.downcast_ref::<Fault>(), Some(Fault::Throttled(_)))
}

impl State {
    pub fn draining(&self, id: &str) -> bool {
        self.draining.contains(id)
    }
    pub fn active(&self, id: &str) -> usize {
        self.jobs.values().filter(|j| j.flow == id).count()
    }
    fn writing(&self, id: &str) -> bool {
        self.writing.as_ref().is_some_and(|j| j.flow == id)
    }
    pub fn busy(&self, id: &str) -> bool {
        self.active(id) > 0
            || self.writing(id)
            || self.draining(id)
            || self.scans.get(id).is_some_and(|s| s.pending.is_some())
    }
    pub(crate) fn switch_identity(&mut self, personal: bool) -> Result<()> {
        ensure!(!self.closed, "Quitting the app");
        for w in self.db.flows()? {
            let f = w.flow;
            ensure!(
                !f.on && !self.busy(&f.id) && !self.db.pending(&f.id)?,
                "Stop all workflows and wait for pending requests before switching GitHub accounts."
            );
        }
        self.db.set_personal_session(personal)?;
        self.scans.clear();
        self.later.clear();
        Ok(())
    }
    pub fn busy_item(&self, i: &Item) -> bool {
        self.jobs
            .values()
            .chain(self.writing.iter())
            .any(|j| j.flow == i.flow && j.number == i.number)
    }
    pub fn running(&self) -> usize {
        self.jobs.len() + usize::from(self.writing.is_some())
    }
    pub fn output(&self, id: i64) -> Option<&VecDeque<String>> {
        self.jobs.get(&id).map(|j| &j.output)
    }
    pub fn choices(&self, id: &str) -> Option<&Value> {
        self.scans.get(id)?.choices.as_ref()
    }
    pub fn stop_job(&self, id: i64) {
        if let Some(j) = self.jobs.get(&id) {
            j.cancel.stop();
        }
    }
    pub fn stop(&mut self, group: &[Flow], drain: bool) -> Result<()> {
        self.db.tx(|| {
            for f in group {
                self.db.disable(f)?;
                self.db.event(
                    "info",
                    if drain {
                        "Draining workflow · No new steps"
                    } else {
                        "Stopped"
                    },
                    Some(&f.id),
                    None,
                )?;
            }
            Ok(())
        })?;
        for f in group {
            if drain {
                self.draining.insert(f.id.clone());
                self.finish_drain(&f.id)?;
            } else {
                self.draining.remove(&f.id);
                for j in self
                    .jobs
                    .values()
                    .chain(self.writing.iter())
                    .filter(|j| j.flow == f.id)
                {
                    j.cancel.stop();
                }
            }
        }
        Ok(())
    }
    fn finish_drain(&mut self, id: &str) -> Result<()> {
        if self.active(id) == 0 && !self.writing(id) && self.draining.remove(id) {
            self.db.event(
                "info",
                "Finished remaining steps and stopped",
                Some(id),
                None,
            )?;
        }
        Ok(())
    }
    pub fn forget(&mut self, id: &str) {
        self.scans.remove(id);
        self.later.retain(|(f, _), _| f != id);
    }
    fn blocked(&self, model: &str) -> Option<&Pause> {
        self.pause.get(model).filter(|p| p.until > now())
    }
    fn step(&self, f: &Flow, i: &Item, a: &Action) -> Step {
        let mut s = a.step(f).expect("agent action");
        if !s.fallback.is_empty()
            && (cheaper_review(f, i, a, &s) || self.blocked(&s.model).is_some())
            && self.blocked(&s.fallback).is_none()
        {
            s.model.clone_from(&s.fallback);
            s.rate = s.fallback_rate;
        }
        s
    }
    fn budget(&self, f: &Flow) -> Result<Option<&'static str>> {
        let l = &f.limits;
        if l.daily_tokens == 0 && l.daily_usd == 0. {
            return Ok(None);
        }
        let mut tokens = 0;
        let mut usd = 0.;
        for target in self.db.group(&f.id)? {
            let s = self.db.stats(&target.id)?;
            tokens += s.tokens_today;
            usd += s.usd_today;
            if l.daily_usd > 0. && s.unknown_today > 0 {
                return Ok(Some("USD (unknown costs)"));
            }
        }
        Ok(daily_limit(l, tokens, usd))
    }
    fn slots(&self, f: &Flow) -> Result<usize> {
        let used: usize = self
            .db
            .group(&f.id)?
            .iter()
            .map(|g| self.active(&g.id))
            .sum();
        Ok(f.limits.slots.saturating_sub(used).min(
            self.db
                .settings()?
                .max_agents
                .saturating_sub(self.jobs.len()),
        ))
    }
    pub fn status(
        &self,
        gh: &dyn GitHub,
        f: &Flow,
        rows: &[Entry],
        error: Option<&str>,
    ) -> Result<Value> {
        let n = self.active(&f.id);
        if self.draining(&f.id) {
            return Ok(status(
                "idle",
                &format!(
                    "Finishing · {} remaining",
                    n + usize::from(self.writing(&f.id))
                ),
            ));
        }
        if !f.on {
            return Ok(status("idle", if n > 0 { "Stopping" } else { "Stopped" }));
        }
        if let Some(warning) = github_warning(gh, f, n, error) {
            return Ok(status("warn", &warning));
        }
        let q = queue(rows);
        if n > 0 {
            return Ok(status(
                "ok",
                &format!(
                    "{n} agent{} working, {} queued",
                    if n == 1 { "" } else { "s" },
                    q.len()
                ),
            ));
        }
        if self.writing(&f.id) {
            return Ok(status("ok", "Updating GitHub"));
        }
        self.waiting(f, rows, &q)
    }
    fn waiting(&self, f: &Flow, rows: &[Entry], q: &[&Entry]) -> Result<Value> {
        if let Some(b) = self.budget(f)? {
            return Ok(status(
                "warn",
                &format!("Daily limit for {b} reached. Resuming at midnight."),
            ));
        }
        if q.is_empty() {
            let mine = rows.iter().filter(|r| r.decision.mine()).count();
            return Ok(status(
                "idle",
                &match mine {
                    0 => "All caught up. Waiting for new items".into(),
                    1 => "One item is waiting for you".into(),
                    _ => format!("{mine} items are waiting for you"),
                },
            ));
        }
        let paused = q
            .iter()
            .filter_map(|r| self.blocked(&self.step(f, &r.item, r.decision.action.as_ref()?).model))
            .collect::<Vec<_>>();
        if paused.len() == q.len()
            && let Some(p) = paused.iter().min_by_key(|p| p.until)
        {
            return Ok(status(
                "warn",
                &format!(
                    "Service unavailable. Retrying at {}: {}",
                    clock_text(p.until),
                    p.why
                ),
            ));
        }
        if self.slots(f)? == 0 {
            return Ok(status("idle", "Waiting for a free agent slot"));
        }
        Ok(status("ok", "Starting the next agent"))
    }
    fn cached(&self, f: &Flow, i: &Item, a: &Action) -> Option<&str> {
        if !f.pr()
            || !matches!(a, Action::Review { .. })
            || !i.bot_threads.is_empty()
            || !i.human_threads.is_empty()
            || i.human_changes
        {
            return None;
        }
        let (head, body) = self.scans.get(&f.id)?.descriptions.get(&i.number)?;
        (head == &i.head).then_some(body)
    }
    fn record_refresh(&mut self, id: &str, n: i64) {
        if let Some(scan) = self.scans.get_mut(id) {
            if let Some(changes) = &mut scan.pending {
                changes.insert(n);
            }
            scan.descriptions.remove(&n);
        }
    }
    fn refresh(&mut self, f: &Flow, n: i64, current: Current) -> Result<Item> {
        self.record_refresh(&f.id, n);
        if let Some(red) = current.base_red {
            self.db.set_red(&f.id, red)?;
        }
        let Some(mut item) = current.item else {
            self.db.remove_item(&f.id, n)?;
            bail!(Fault::Moved);
        };
        ensure!(
            item.repo == f.repo && item.number == n,
            "GitHub returned a different item"
        );
        self.db.save_item(&f.id, &item)?;
        let saved = self.db.item(&f.id, n)?.context("Item no longer open")?;
        item.head = saved.head;
        item.head_seen = saved.head_seen;
        item.sensitive = saved.sensitive;
        item.flow = f.id.clone();
        Ok(item)
    }
    fn confirm(
        &self,
        f: &Flow,
        old: &Item,
        item: &Item,
        action: &Action,
        ignore: Option<i64>,
    ) -> Result<Vec<Run>> {
        let mut current = self.db.flow(&f.id)?;
        // Drain disables scheduling while agents that already own a slot finish preparation.
        if ignore.is_some() && self.draining(&f.id) {
            current.on = f.on;
        }
        if self.closed || current != *f || old.head != item.head {
            bail!(Fault::Moved);
        }
        let mut runs = self.db.runs(item)?;
        runs.retain(|r| Some(r.id) != ignore);
        let facts = self.db.facts(f)?;
        let d = decide(
            item,
            &runs,
            f,
            facts.get(&item.number).context("Item no longer open")?,
        );
        if d.action.as_ref() != Some(action) {
            bail!(Fault::Moved);
        }
        Ok(runs)
    }
    pub fn sync_tasks(&self, f: &Flow) -> Result<()> {
        ensure!(f.source == Source::Tasks, "Wrong workflow");
        let items = self
            .db
            .tasks(&f.id)?
            .iter()
            .map(|t| github::work_item(f, t))
            .collect::<Vec<_>>();
        self.db.sync(&f.id, &items, false)
    }
    fn finish_scan(&mut self, f: &Flow, result: Result<Scan>) -> Result<()> {
        let Some(s) = self.scans.get_mut(&f.id) else {
            return Ok(());
        };
        let changed = s.pending.take().unwrap_or_default();
        let current = self.db.flow(&f.id)?;
        if current
            != (Flow {
                on: current.on,
                ..f.clone()
            })
        {
            s.at = 0;
            return Ok(());
        }
        let mut scan = match result {
            Ok(scan) => scan,
            Err(e) if throttled(&e) => {
                s.at = 0;
                return Ok(());
            }
            Err(e) => {
                let msg = message(&e);
                if !self
                    .db
                    .flows()?
                    .iter()
                    .any(|w| w.flow.id == f.id && w.error.as_ref() == Some(&msg))
                {
                    self.db.event(
                        "error",
                        &format!("GitHub request: {msg}"),
                        Some(&f.id),
                        None,
                    )?;
                }
                return self.db.scan_error(&f.id, &msg);
            }
        };
        scan.items.retain(|i| !changed.contains(&i.number));
        if f.pr() {
            s.descriptions = scan
                .items
                .iter()
                .map(|i| (i.number, (i.head.clone(), shorten(&i.body, 16000))))
                .collect();
        }
        for n in changed {
            scan.items.extend(self.db.item(&f.id, n)?);
        }
        let red = ci_state(&scan.base, &f.conditions.required_checks).0 == "fail";
        self.db.sync(&f.id, &scan.items, red)?;
        s.cost = scan.cost;
        s.choices = Some(github::filter_options(
            &scan.items,
            &scan.base,
            &scan.labels,
        ));
        Ok(())
    }
}

fn daily_limit(l: &Limits, tokens: i64, usd: f64) -> Option<&'static str> {
    if l.daily_tokens > 0 && tokens >= l.daily_tokens {
        Some("Tokens")
    } else if l.daily_usd > 0. && usd >= l.daily_usd {
        Some("USD")
    } else {
        None
    }
}
fn status(level: &str, text: &str) -> Value {
    json!({"level":level,"text":text})
}
fn github_warning(gh: &dyn GitHub, f: &Flow, n: usize, error: Option<&str>) -> Option<String> {
    if !gh.configured(&f.repo) {
        return Some("GitHub App key required. Check settings.".into());
    }
    let api = gh.budget(&f.repo);
    if let Some(reason) = api
        .pause(Pool::Graph)
        .filter(|_| f.source != Source::Tasks)
        .or_else(|| api.pause(Pool::Rest))
    {
        return Some(if n > 0 {
            format!("{reason} · {n} active")
        } else {
            reason
        });
    }
    error.map(|err| format!("GitHub request failed. Will retry: {err}"))
}

impl Engine {
    pub fn new(
        db: Store,
        gh: Arc<dyn GitHub>,
        ws: Arc<dyn Workspace>,
        agent: Arc<dyn Agent>,
        data: &Path,
    ) -> Result<Arc<Self>> {
        for r in db.running()? {
            if write_pass(&r.pass) {
                db.failed(
                    r.id,
                    "agent",
                    "Interrupted request. Check GitHub before retrying.",
                )?;
                if let Some(i) = db.item(&r.flow, r.number)?.filter(|i| i.head == r.head) {
                    db.unmark(&i, &r.pass)?;
                }
                db.event(
                    "warn",
                    "Interrupted write. Check GitHub before retrying.",
                    Some(&r.flow),
                    Some(r.number),
                )?;
            } else {
                if let Some(pid) = r.pid {
                    process::recover(pid, &data.join("jobs").join(r.id.to_string()));
                }
                ws.cleanup(r.id);
                db.void(r.id)?;
                db.event(
                    "info",
                    &format!("{}: requeued after restart", label(&r.pass)),
                    Some(&r.flow),
                    Some(r.number),
                )?;
            }
        }
        Ok(Arc::new(Self {
            gh,
            ws,
            agent,
            inner: Mutex::new(State {
                db,
                jobs: HashMap::new(),
                writing: None,
                scans: HashMap::new(),
                pause: HashMap::new(),
                later: HashMap::new(),
                draining: HashSet::new(),
                turn: 0,
                beat: now(),
                closed: false,
            }),
        }))
    }
    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.inner.lock().expect("Scheduler state unavailable")
    }
    fn fetch(&self, f: &Flow, n: i64) -> Result<Current> {
        if f.source != Source::Tasks {
            return self.gh.one(f, n);
        }
        let item = self
            .state()
            .db
            .tasks(&f.id)?
            .iter()
            .find(|t| t.number == n)
            .map(|t| github::work_item(f, t));
        Ok(Current {
            item,
            base_red: None,
        })
    }
    pub fn scan(self: &Arc<Self>, id: &str) -> Result<()> {
        let mut state = self.state();
        let f = state.db.flow(id)?;
        self.start_scan(&mut state, &f)
    }
    fn start_scan(self: &Arc<Self>, state: &mut State, f: &Flow) -> Result<()> {
        if state.closed {
            return Ok(());
        }
        if f.source == Source::Tasks {
            return state.sync_tasks(f);
        }
        let s = state.scans.entry(f.id.clone()).or_default();
        if s.pending.is_some() {
            return Ok(());
        }
        if self.gh.budget(&f.repo).pause(Pool::Graph).is_some() {
            s.at = 0;
            return Ok(());
        }
        s.at = now();
        s.pending = Some(HashSet::new());
        let me = self.clone();
        let flow = f.clone();
        let result = thread::Builder::new().name("scan".into()).spawn(move || {
            let result = guarded(|| me.gh.scan(&flow));
            let mut s = me.state();
            if let Err(e) = s.finish_scan(&flow, result) {
                let _ = s.db.scan_error(&flow.id, &message(&e));
            }
        });
        if let Err(e) = result {
            s.pending = None;
            return Err(e.into());
        }
        Ok(())
    }
    pub fn tick(self: &Arc<Self>) -> Result<()> {
        let mut s = self.state();
        if s.closed {
            return Ok(());
        }
        let mut flows = s.db.flows()?;
        let count = flows.len().max(1);
        flows.rotate_left(s.turn % count);
        s.turn = (s.turn + 1) % count;
        let active = flows
            .iter()
            .filter(|w| w.flow.on && w.flow.source != Source::Tasks)
            .count();
        s.later.retain(|_, t| *t > now());
        for w in flows {
            let f = w.flow;
            if !self.gh.configured(&f.repo) {
                continue;
            }
            let cached = self.refresh_due(&mut s, &f, active)?;
            if !s.ready(&f, w.scanned)? {
                continue;
            }
            if let Err(e) = self.advance(&mut s, &f, cached) {
                s.db.event(
                    "error",
                    &format!("Scheduler: {}", message(&e)),
                    Some(&f.id),
                    None,
                )?;
            }
        }
        s.beat = now();
        Ok(())
    }
    fn refresh_due(self: &Arc<Self>, s: &mut State, f: &Flow, active: usize) -> Result<bool> {
        let api = self.gh.budget(&f.repo);
        if f.on && api.needs_probe() {
            let gh = self.gh.clone();
            let repo = f.repo.clone();
            thread::Builder::new()
                .name("quota".into())
                .spawn(move || gh.probe(&repo))?;
        }
        if f.source == Source::Tasks {
            return Ok(false);
        }
        if api.pause(Pool::Graph).is_some() {
            s.scans.entry(f.id.clone()).or_default().at = 0;
            return Ok(true);
        }
        if f.on && s.scans.values().filter(|a| a.pending.is_some()).count() < 4 {
            let due = s
                .scans
                .get(&f.id)
                .is_none_or(|a| now() - a.at >= 120_000.max(api.scan_delay(a.cost, active)));
            if due {
                self.start_scan(s, f)?;
            }
        }
        Ok(false)
    }
    fn advance(self: &Arc<Self>, s: &mut State, f: &Flow, cached: bool) -> Result<()> {
        let rows = s.db.overview(f)?;
        if !cached && s.writing.is_none() && self.gh.budget(&f.repo).pause(Pool::Rest).is_none() {
            self.publish_next(s, f, &rows)?;
        }
        if f.on {
            self.fill_slots(s, f, &rows, cached)?;
        }
        Ok(())
    }
    fn publish_next(self: &Arc<Self>, s: &mut State, f: &Flow, rows: &[Entry]) -> Result<()> {
        for r in rows {
            let i = &r.item;
            let Some(a) = &r.decision.action else {
                continue;
            };
            let Some(pass) = a.write() else {
                continue;
            };
            if s.busy_item(i) || s.later.contains_key(&(f.id.clone(), i.number)) {
                continue;
            }
            if !f.on && !s.db.marked(i, pass)? {
                continue;
            }
            return self.start_write(s, f, i, a);
        }
        Ok(())
    }
    fn fill_slots(
        self: &Arc<Self>,
        s: &mut State,
        f: &Flow,
        rows: &[Entry],
        cached: bool,
    ) -> Result<()> {
        let mut free = s.slots(f)?;
        if free == 0 || s.budget(f)?.is_some() {
            return Ok(());
        }
        for r in queue(rows) {
            if free == 0 {
                break;
            }
            let i = &r.item;
            let a = r.decision.action.as_ref().unwrap();
            let step = s.step(f, i, a);
            if !s.available(f, i, a, &step, cached) {
                continue;
            }
            self.start_agent(s, f, i, a, step)?;
            free -= 1;
        }
        Ok(())
    }
    pub fn close(&self) {
        {
            let mut state = self.state();
            state.closed = true;
            for j in state.jobs.values().chain(state.writing.iter()) {
                j.cancel.stop();
            }
        }
        let start = Instant::now();
        while self.state().running() > 0 && start.elapsed() < Duration::from_secs(8) {
            thread::sleep(Duration::from_millis(20));
        }
    }
}
impl State {
    fn ready(&self, f: &Flow, scanned: Option<i64>) -> Result<bool> {
        Ok(scanned.is_some() && !self.draining(&f.id) && (f.on || self.db.pending(&f.id)?))
    }
    fn available(&self, f: &Flow, i: &Item, a: &Action, step: &Step, cached: bool) -> bool {
        self.blocked(&step.model).is_none()
            && !self.busy_item(i)
            && (!cached || self.cached(f, i, a).is_some())
    }
}
