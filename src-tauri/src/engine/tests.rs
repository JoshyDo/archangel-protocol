use super::*;
use crate::{
    agent::{Beat, Request, Usage},
    budget::Budget,
    catalog::Catalog,
    decide::Stage,
    github::{Identity, Pull, Repo},
    process::Tools,
    service::Service,
    store::Task,
    workspace::{Change, Prepared, RuleText, tests::Fixture},
};
use std::{
    fs,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
};

fn flow(source: Source) -> Flow {
    let mut f = Flow::new("one", source, "o/r");
    f.steps.truncate(1);
    f.on = true;
    f
}
fn pr(n: i64) -> Item {
    Item {
        repo: "o/r".into(),
        number: n,
        title: format!("PR {n}"),
        url: format!("https://github.com/o/r/pull/{n}"),
        head: format!("h{n}"),
        origin: format!("h{n}"),
        head_ref: "feature".into(),
        head_repo: "o/r".into(),
        lines: 10,
        base: "main".into(),
        mergeable: "MERGEABLE".into(),
        can_push: true,
        checks: vec![Check {
            name: "build".into(),
            state: "ok".into(),
            job: Some(1),
        }],
        ..Default::default()
    }
}
fn approved(n: i64) -> Item {
    Item {
        bot: "approved".into(),
        ..pr(n)
    }
}
fn pass() -> Value {
    let rules = (1..=4)
        .map(|n| json!({"id":format!("R{n}"),"status":"ok","note":""}))
        .collect::<Vec<_>>();
    json!({"verdict":"approve","summary":"ok","rules":rules,"findings":[],"bot":[]})
}
fn changes() -> Value {
    let mut v = pass();
    v["verdict"] = json!("changes");
    v["findings"] = json!([{"severity":"blocker","file":"a","line":1,"text":"incorrect result"}]);
    v
}

fn wait(mut predicate: impl FnMut() -> bool) {
    let start = Instant::now();
    while !predicate() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "engine did not reach expected state"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

#[derive(Default)]
struct Gate {
    entered: AtomicBool,
    blocked: AtomicBool,
}
impl Gate {
    fn block(&self) {
        self.blocked.store(true, SeqCst);
    }
    fn enter(&self) {
        self.entered.store(true, SeqCst);
        wait(|| !self.blocked.load(SeqCst));
    }
    fn entered(&self) {
        wait(|| self.entered.load(SeqCst));
    }
    fn release(&self) {
        self.blocked.store(false, SeqCst);
    }
}

#[derive(Default)]
struct Remote {
    items: Mutex<Vec<Item>>,
    api: Budget,
    red: AtomicBool,
    fetch_gate: Gate,
    merge_gate: Gate,
    scan_gate: Gate,
    writes: Mutex<Vec<String>>,
    prompts: Mutex<Vec<String>>,
}
impl GitHub for Remote {
    fn scan(&self, f: &Flow) -> Result<Scan> {
        let mut items = self.items.lock().unwrap().clone();
        for i in &mut items {
            i.repo.clone_from(&f.repo);
        }
        self.scan_gate.enter();
        Ok(Scan {
            items,
            base: vec![],
            labels: vec!["bug".into()],
            cost: 1,
        })
    }
    fn one(&self, f: &Flow, n: i64) -> Result<Current> {
        self.fetch_gate.enter();
        let item = self
            .items
            .lock()
            .unwrap()
            .iter()
            .find(|i| i.number == n)
            .map(|i| Item {
                repo: f.repo.clone(),
                ..i.clone()
            });
        Ok(Current {
            item,
            base_red: Some(self.red.load(SeqCst)),
        })
    }
    fn repo_info(&self, r: &str) -> Result<Repo> {
        Ok(Repo {
            name: r.into(),
            method: "squash".into(),
            base: "main".into(),
            push_repo: r.into(),
        })
    }
    fn has_file(&self, _: &str, _: &str) -> Result<bool> {
        Ok(false)
    }
    fn repositories(&self, _: &str) -> Result<Vec<String>> {
        Ok(vec!["o/second".into()])
    }
    fn merge(&self, i: &Item, _: &str) -> Result<()> {
        self.merge_gate.enter();
        self.writes
            .lock()
            .unwrap()
            .push(format!("merge {}#{}", i.repo, i.number));
        self.items.lock().unwrap().retain(|x| x.number != i.number);
        Ok(())
    }
    fn comment(&self, i: &Item, _: &str) -> Result<()> {
        self.writes
            .lock()
            .unwrap()
            .push(format!("comment {}", i.number));
        Ok(())
    }
    fn open_pr(&self, _: &Flow, branch: &str, title: &str, body: &str) -> Result<Pull> {
        self.writes
            .lock()
            .unwrap()
            .push(format!("open {branch}: {title} {body}"));
        Ok(Pull {
            number: 42,
            url: "https://github.com/o/r/pull/42".into(),
        })
    }
    fn log(&self, _: &str, _: i64) -> Result<String> {
        Ok("CI diagnostic".into())
    }
    fn identity(&self) -> Result<Identity> {
        Ok(Identity {
            name: "Test".into(),
            email: "test@example.invalid".into(),
        })
    }
    fn budget(&self, _: &str) -> &Budget {
        &self.api
    }
}
impl Workspace for Remote {
    fn prepare(
        &self,
        _: &Item,
        f: &Flow,
        _: i64,
        _: bool,
        _: &Cancel,
        _: &dyn Fn(&str),
    ) -> Result<Prepared> {
        let mut w = Prepared::default();
        w.diff = "+new line\n".repeat(90);
        w.base_sha = "base".into();
        w.rules = f
            .rule_files
            .iter()
            .map(|file| RuleText {
                file: file.clone(),
                text: "Base rule".into(),
            })
            .collect();
        Ok(w)
    }
    fn commit(
        &self,
        _: &str,
        id: i64,
        _: &Prepared,
        _: &str,
        _: &Identity,
        _: &Cancel,
    ) -> Result<Option<Change>> {
        Ok(Some(Change {
            sha: format!("fix{id}"),
            files: vec!["a".into()],
        }))
    }
    fn patch(&self, _: &str, _: &str, _: &str) -> Result<String> {
        Ok("+delta line\n".into())
    }
    fn push(&self, _: &str, sha: &str, _: &str, branch: &str, _: &Cancel) -> Result<()> {
        self.writes
            .lock()
            .unwrap()
            .push(format!("push {sha} {branch}"));
        Ok(())
    }
    fn cleanup(&self, _: i64) {}
}

struct FakeAgent<F>(Arc<Remote>, F);
impl<F> Agent for FakeAgent<F>
where
    F: Fn(&Request, &Cancel) -> Result<Value> + Send + Sync,
{
    fn run(
        &self,
        r: Request,
        cancel: &Cancel,
        beat: &mut dyn FnMut(Beat) -> Result<()>,
    ) -> Result<Value> {
        self.0.prompts.lock().unwrap().push(r.prompt.to_owned());
        beat(Beat::Progress(
            Some("working"),
            &Usage {
                tokens: 100,
                cached: 500,
                usd: Some(0.5),
            },
        ))?;
        (self.1)(&r, cancel)
    }
}
struct Case {
    svc: Service,
    remote: Arc<Remote>,
    _dir: tempfile::TempDir,
}
impl Case {
    fn new(
        f: Flow,
        items: Vec<Item>,
        agent: impl Fn(&Request, &Cancel) -> Result<Value> + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::with_workspace(f, items, agent, None)
    }
    fn with_workspace(
        f: Flow,
        items: Vec<Item>,
        agent: impl Fn(&Request, &Cancel) -> Result<Value> + Send + Sync + 'static,
        ws: Option<Arc<dyn Workspace>>,
    ) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let db = Store::open(&dir.path().join("test.db"))?;
        db.save(&f)?;
        let remote = Arc::new(Remote {
            items: Mutex::new(items),
            ..Default::default()
        });
        let agent = Arc::new(FakeAgent(remote.clone(), agent));
        let engine = Engine::new(
            db,
            remote.clone(),
            ws.unwrap_or_else(|| remote.clone()),
            agent,
            dir.path(),
        )?;
        let svc = Service {
            engine,
            catalog: Catalog::new(Tools::new(dir.path())),
            keys: Default::default(),
        };
        svc.engine.scan(&f.id)?;
        let case = Self {
            svc,
            remote,
            _dir: dir,
        };
        case.idle();
        Ok(case)
    }
    fn state(&self) -> MutexGuard<'_, State> {
        self.svc.engine.state()
    }
    fn idle(&self) {
        wait(|| {
            let s = self.state();
            s.running() == 0 && s.scans.values().all(|v| v.pending.is_none())
        });
    }
    fn tick(&self) -> Result<()> {
        self.svc.engine.tick()
    }
    fn steps(&self, n: usize) -> Result<()> {
        for _ in 0..n {
            self.tick()?;
            self.idle();
        }
        Ok(())
    }
    fn control(&self, act: &str) -> Result<Value> {
        self.svc.call(act, &json!({"id":"one"}))
    }
    fn select(&self, act: &str, n: i64) -> Result<Value> {
        let i = self.state().db.item("one", n)?.unwrap();
        self.svc
            .call(act, &json!({"flow":"one","number":n,"head":i.head}))
    }
    fn rows(&self) -> Result<Vec<Entry>> {
        let s = self.state();
        s.db.overview(&s.db.flow("one")?)
    }
    fn writes(&self) -> Vec<String> {
        self.remote.writes.lock().unwrap().clone()
    }
}

#[test]
fn drain_during_preparation_finishes_only_the_active_slots() -> Result<()> {
    let mut f = flow(Source::Prs);
    f.then.merge = "auto".into();
    f.then.auto_needs_bot = false;
    let c = Case::new(f, (1..=5).map(pr).collect(), |_, _| Ok(pass()))?;
    c.remote.fetch_gate.block();
    c.tick()?;
    c.remote.fetch_gate.entered();
    c.control("drain")?;
    assert!(c.state().draining("one"));
    assert!(c.control("start").is_err());
    c.remote.fetch_gate.release();
    c.idle();
    c.steps(2)?;
    assert!(!c.state().draining("one"));
    assert_eq!(
        c.rows()?
            .iter()
            .filter(|r| r.decision.stage == Stage::Ready)
            .count(),
        3
    );
    assert_eq!(c.remote.prompts.lock().unwrap().len(), 3);
    assert!(c.writes().is_empty());
    Ok(())
}

#[test]
fn drain_waits_for_an_inflight_merge_and_clears_all_other_clicks() -> Result<()> {
    let c = Case::new(
        flow(Source::Prs),
        vec![approved(1), approved(2)],
        |_, _| unreachable!(),
    )?;
    c.select("merge", 1)?;
    c.select("merge", 2)?;
    c.remote.merge_gate.block();
    c.tick()?;
    c.remote.merge_gate.entered();
    c.control("drain")?;
    assert!(c.state().draining("one"));
    c.remote.merge_gate.release();
    c.idle();
    c.control("start")?;
    c.idle();
    c.steps(2)?;
    assert_eq!(c.writes().len(), 1);
    assert_eq!(c.state().db.stats("one")?.done_today, 1);
    Ok(())
}

#[test]
fn stop_during_last_request_cancels_the_merge() -> Result<()> {
    let mut f = flow(Source::Prs);
    f.then.merge = "auto".into();
    let c = Case::new(f, vec![approved(1)], |_, _| unreachable!())?;
    c.remote.fetch_gate.block();
    c.tick()?;
    c.remote.fetch_gate.entered();
    c.control("stop")?;
    c.remote.fetch_gate.release();
    c.idle();
    c.steps(1)?;
    assert!(c.writes().is_empty());
    Ok(())
}

#[test]
fn click_only_applies_to_the_selected_head_and_stale_scans_cannot_restore_it() -> Result<()> {
    let c = Case::new(flow(Source::Prs), vec![approved(1)], |_, _| unreachable!())?;
    c.select("merge", 1)?;
    c.remote.scan_gate.entered.store(false, SeqCst);
    c.remote.scan_gate.block();
    c.svc.engine.scan("one")?;
    c.remote.scan_gate.entered();
    c.remote.items.lock().unwrap()[0].head = "new".into();
    c.tick()?;
    wait(|| c.state().running() == 0);
    c.remote.scan_gate.release();
    c.idle();
    assert_eq!(c.rows()?[0].item.head, "new");
    assert!(c.writes().is_empty());
    assert!(
        c.svc
            .call("merge", &json!({"flow":"one","number":1,"head":"h1"}))
            .is_err()
    );
    c.control("stop")?;
    c.select("merge", 1)?;
    c.steps(2)?;
    assert_eq!(c.writes(), ["merge o/r#1"]);
    Ok(())
}

#[test]
fn temporary_personal_session_overrides_auto_writes_until_a_click() -> Result<()> {
    let mut f = flow(Source::Prs);
    f.then.merge = "auto".into();
    f.then.findings = "auto".into();
    f.then.ci = "fix".into();
    f.then.push = "auto".into();
    let mut red = pr(3);
    red.checks[0].state = "fail".into();
    let c = Case::new(f, vec![approved(1), pr(2), red], |r, _| {
        if r.write {
            Ok(
                json!({"status":"done","title":"Repair","summary":"Repaired","addressed":[{"id":"P1","status":"fixed","note":"ok"}]}),
            )
        } else {
            Ok(changes())
        }
    })?;
    assert!(c.state().switch_identity(true).is_err());
    c.control("stop")?;
    c.state().switch_identity(true)?;
    c.steps(2)?;
    assert!(c.remote.prompts.lock().unwrap().is_empty());
    assert!(c.select("merge", 1).is_err());
    c.control("start")?;
    c.idle();
    c.steps(5)?;
    assert!(c.writes().is_empty());
    for (n, kind) in [(1, "merge"), (2, "post"), (3, "push")] {
        assert_eq!(c.select("detail", n)?["can"][kind], true);
        c.select(kind, n)?;
    }
    c.steps(6)?;
    let writes = c.writes();
    assert_eq!(writes.len(), 3);
    assert!(writes.contains(&"merge o/r#1".into()) && writes.contains(&"comment 2".into()));
    assert!(writes.iter().any(|w| w.starts_with("push fix")));
    c.control("stop")?;
    c.state().switch_identity(false)?;
    let saved = c.state().db.flow("one")?;
    assert!(!saved.on);
    assert_eq!(saved.then.merge, "auto");
    Ok(())
}

#[test]
fn personal_session_blocks_automatic_branch_push_and_pr_creation() -> Result<()> {
    let mut f = flow(Source::Tasks);
    f.on = false;
    f.then.open = "auto".into();
    let c = Case::new(f, vec![], |r, _| {
        if r.write {
            Ok(json!({"status":"done","title":"Implement","summary":"Done","addressed":[]}))
        } else {
            Ok(pass())
        }
    })?;
    c.state().switch_identity(true)?;
    c.svc
        .call("addTask", &json!({"flow":"one","title":"Add a setting"}))?;
    c.control("start")?;
    c.steps(6)?;
    assert!(c.writes().is_empty());
    c.select("open", 1)?;
    c.steps(3)?;
    assert_eq!(c.writes().len(), 2);
    Ok(())
}

#[test]
fn automatic_merges_recheck_base_ci_sensitive_paths_and_hourly_limit() -> Result<()> {
    let mut f = flow(Source::Prs);
    f.then.merge = "auto".into();
    f.limits.merges_per_hour = 2;
    let mut items = (1..=5).map(approved).collect::<Vec<_>>();
    items[4].sensitive = true;
    let c = Case::new(f, items, |_, _| unreachable!())?;
    c.remote.red.store(true, SeqCst);
    c.steps(2)?;
    assert!(c.writes().is_empty());
    c.remote.red.store(false, SeqCst);
    c.svc.engine.scan("one")?;
    c.idle();
    c.steps(5)?;
    assert_eq!(c.writes(), ["merge o/r#4", "merge o/r#3"]);
    Ok(())
}

#[test]
fn stop_cancels_workers_and_restart_reuses_the_slots() -> Result<()> {
    let c = Case::new(flow(Source::Prs), (1..=6).map(pr).collect(), |_, cancel| {
        wait(|| cancel.stopped());
        bail!(Fault::Stopped)
    })?;
    c.svc
        .call("setting", &json!({"key":"maxAgents","value":2}))?;
    for _ in 0..2 {
        c.tick()?;
        wait(|| {
            c.state()
                .jobs
                .values()
                .filter(|j| !j.output.is_empty())
                .count()
                == 2
        });
        let view = c.svc.state()?;
        assert_eq!(view["flows"][0]["running"][0]["output"], json!(["working"]));
        assert_eq!(c.state().running(), 2);
        c.control("stop")?;
        c.idle();
        assert!(c.state().db.running()?.is_empty());
        c.control("start")?;
        c.idle();
    }
    Ok(())
}

#[test]
fn run_caps_discard_tokens_and_reported_cost_precedes_the_estimate() -> Result<()> {
    let mut f = flow(Source::Prs);
    f.economy.per_run = 1000;
    f.limits.daily_usd = 0.5;
    f.limits.slots = 1;
    f.steps[0].rate = Some(1.);
    f.writer.rate = Some(1.);
    let c = Case::new(f, vec![pr(1), pr(2)], |_, _| Ok(pass()))?;
    c.steps(3)?;
    assert_eq!(c.state().db.stats("one")?.usd_today, 0.5);
    assert!(
        c.svc.state()?["flows"][0]["status"]["text"]
            .as_str()
            .unwrap()
            .contains("USD")
    );
    let mut f = flow(Source::Prs);
    f.economy.per_run = 100;
    let c = Case::new(f, vec![pr(1)], |_, _| Ok(pass()))?;
    c.steps(3)?;
    assert_eq!(c.rows()?[0].decision.stage, Stage::Human);
    assert_eq!(c.state().db.efficiency("one")?[0]["discarded"], 100);
    Ok(())
}

#[test]
fn delta_review_requires_an_exact_fix_and_an_unchanged_full_approval() -> Result<()> {
    for (head, changed, delta) in [
        ("fix", false, true),
        ("other", false, false),
        ("fix", true, false),
    ] {
        let mut f = flow(Source::Prs);
        f.economy.profile = "balanced".into();
        f.economy.delta = true;
        let c = Case::new(f, vec![pr(1)], |_, _| Ok(pass()))?;
        c.steps(1)?;
        {
            let s = c.state();
            let item = s.db.item("one", 1)?.unwrap();
            let id = s.db.start_run(&item, FIX, "writer")?;
            s.db.finish(
                id,
                None,
                Some(&Work {
                    status: "done".into(),
                    commit: Some("fix".into()),
                    pushed: true,
                    ..Default::default()
                }),
            )?;
        }
        {
            let mut items = c.remote.items.lock().unwrap();
            items[0].head = head.into();
            if changed {
                items[0].body = "Additional requirements".into();
            }
        }
        c.svc.engine.scan("one")?;
        c.idle();
        c.steps(1)?;
        let history = c.state().db.history("one", 1)?;
        let review = history[0].verdict.as_ref().unwrap();
        assert_eq!(review.delta_from.as_deref(), delta.then_some("h1"));
        assert_eq!(review.baseline.is_some(), !delta);
        let prompts = c.remote.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[1].contains("+delta line"), delta);
        assert_eq!(prompts[1].contains("+new line"), !delta);
    }
    Ok(())
}

#[test]
fn findings_and_confirmed_fixes_are_sent_once() -> Result<()> {
    let mut f = flow(Source::Prs);
    f.then.findings = "auto".into();
    f.then.ci = "fix".into();
    let mut red = pr(2);
    red.checks[0].state = "fail".into();
    let c = Case::new(f, vec![pr(1), red], |r, _| {
        if r.write {
            ensure!(r.prompt.contains("CI diagnostic"), "missing CI log");
            Ok(
                json!({"status":"done","title":"Repair","summary":"Repaired","addressed":[{"id":"P1","status":"fixed","note":"ok"}]}),
            )
        } else {
            Ok(changes())
        }
    })?;
    c.steps(4)?;
    assert_eq!(c.writes(), ["comment 1"]);
    c.select("push", 2)?;
    c.steps(4)?;
    let writes = c.writes();
    assert_eq!(writes.len(), 2);
    assert!(writes[1].starts_with("push fix") && writes[1].ends_with(" feature"));
    Ok(())
}

#[test]
fn remote_issue_selection_and_publication_keep_the_link() -> Result<()> {
    let f = flow(Source::Issues);
    let i = github::work_item(
        &f,
        &Task {
            number: 7,
            title: "Issue".into(),
            body: "intent".into(),
            created: 0,
        },
    );
    let c = Case::new(f, vec![i], |r, _| {
        if r.write {
            Ok(json!({"status":"done","title":"Implement issue","summary":"Done","addressed":[]}))
        } else {
            Ok(pass())
        }
    })?;
    c.steps(1)?;
    assert_eq!(c.rows()?[0].decision.stage, Stage::Wait);
    c.select("pick", 7)?;
    c.steps(3)?;
    assert_eq!(c.rows()?[0].decision.stage, Stage::Ready);
    c.select("open", 7)?;
    c.steps(3)?;
    assert_eq!(c.rows()?[0].decision.stage, Stage::Done);
    assert_eq!(c.writes().len(), 2);
    assert!(c.writes()[1].contains("Closes #7"));
    Ok(())
}

#[test]
fn publish_uses_the_current_issue_revision_and_sensitive_paths() -> Result<()> {
    let mut f = flow(Source::Issues);
    f.conditions.pick = false;
    let issue = |body: &str| {
        github::work_item(
            &f,
            &Task {
                number: 7,
                title: "Issue".into(),
                body: body.into(),
                created: 0,
            },
        )
    };
    let c = Case::new(f.clone(), vec![issue("initial request")], |r, _| {
        if !r.write {
            return Ok(pass());
        }
        let title = if r.prompt.contains("initial request") {
            "Obsolete"
        } else {
            "Current"
        };
        Ok(json!({"status":"done","title":title,"summary":title,"addressed":[]}))
    })?;
    c.steps(2)?;
    let first = &c.rows()?[0];
    assert_eq!(first.decision.stage, Stage::Ready);
    assert_eq!(c.state().db.builds(&first.item)?[0].title, "Obsolete");
    c.remote.items.lock().unwrap()[0] = issue("revised request");
    c.svc.engine.scan("one")?;
    c.idle();
    c.steps(2)?;
    assert!(!c.rows()?[0].item.sensitive);

    f.then.sensitive_paths.push("a".into());
    f.then.open = "auto".into();
    c.svc.call("save", &json!({"id":"one","flow":f}))?;
    c.idle();
    c.steps(2)?;
    assert!(c.writes().is_empty());
    assert!(c.rows()?[0].item.sensitive);
    c.select("open", 7)?;
    c.steps(1)?;
    let writes = c.writes();
    assert_eq!(writes.len(), 2);
    assert!(writes[1].contains("Current") && !writes[1].contains("Obsolete"));
    Ok(())
}

#[test]
fn real_git_task_build_fix_review_publish() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.run(&["checkout", "-q", "main"])?;
    let ws = Arc::new(fixture.git);
    let c = Case::with_workspace(
        flow(Source::Tasks),
        vec![],
        |r, _| {
            let file = r.dir.join("src/a");
            if r.write {
                let first = r.step.name == BUILD;
                fs::write(file, if first { "initial\n" } else { "fixed\n" })?;
                let addressed = if first {
                    json!([])
                } else {
                    json!([{"id":"P1","status":"fixed","note":"resolved"}])
                };
                return Ok(
                    json!({"status":"done","title":if first{"Build"}else{"Correct"},"summary":"done","addressed":addressed}),
                );
            }
            Ok(if fs::read_to_string(file)? == "fixed\n" {
                pass()
            } else {
                changes()
            })
        },
        Some(ws),
    )?;
    c.svc.call(
        "addTask",
        &json!({"flow":"one","title":"Implement","body":"details"}),
    )?;
    let first = c.rows()?[0].item.head.clone();
    c.svc.call(
        "editTask",
        &json!({"flow":"one","number":1,"head":first,"title":"Edited","body":"changed"}),
    )?;
    assert_ne!(c.rows()?[0].item.head, first);
    c.steps(4)?;
    assert_eq!(c.rows()?[0].decision.stage, Stage::Ready);
    assert!(c.writes().is_empty());
    c.select("open", 1)?;
    c.steps(2)?;
    assert_eq!(c.rows()?[0].decision.stage, Stage::Done);
    assert!(c.writes()[0].starts_with("open taktgeber/aufgabe-1-one: Build"));
    let output = std::process::Command::new("git")
        .current_dir(&fixture.root)
        .args(["show", "taktgeber/aufgabe-1-one:a"])
        .output()?;
    assert_eq!(output.stdout, b"fixed\n");
    Ok(())
}

#[test]
fn shared_slots_and_rules_do_not_mix_equal_numbers_across_repos() -> Result<()> {
    let mut f = flow(Source::Prs);
    f.on = false;
    f.limits.slots = 1;
    let c = Case::new(f.clone(), vec![pr(1)], |_, _| Ok(pass()))?;
    let mut update = json!(f);
    update["repositories"] = json!(["o/second"]);
    c.svc.call("save", &json!({"id":"one","flow":update}))?;
    c.idle();
    c.control("start")?;
    c.idle();
    c.steps(1)?;
    assert_eq!(c.remote.prompts.lock().unwrap().len(), 1);
    c.steps(1)?;
    assert_eq!(c.remote.prompts.lock().unwrap().len(), 2);
    c.control("stop")?;
    c.select("merge", 1)?;
    update["rules"] = json!(["Updated"]);
    c.svc.call("save", &json!({"id":"one","flow":update}))?;
    c.idle();
    c.steps(1)?;
    assert!(c.writes().is_empty());
    let s = c.state();
    let group = s.db.group("one")?;
    assert_eq!(group.len(), 2);
    for f in group {
        assert_eq!(f.rules, ["Updated"]);
        assert_eq!(s.db.overview(&f)?[0].decision.stage, Stage::Queue);
    }
    Ok(())
}

#[test]
fn repository_edits_check_other_workflows_before_removing_tasks() -> Result<()> {
    let mut f = flow(Source::Tasks);
    f.on = false;
    let c = Case::new(f.clone(), vec![], |_, _| Ok(pass()))?;
    let create = |source: &str| c.svc.call("create", &json!({"source":source,"repo":"O/R"}));
    assert!(create("tasks").is_err());
    create("prs")?;
    c.svc
        .call("create", &json!({"source":"tasks","repo":"o/third"}))?;
    let mut update = json!(f);
    let save = |v: &Value| c.svc.call("save", &json!({"id":"one","flow":v}));
    update["repositories"] = json!(["o/second"]);
    save(&update)?;
    c.idle();
    let second = c.state().db.group("one")?.remove(1);
    c.svc
        .call("addTask", &json!({"flow":second.id,"title":"Keep this"}))?;
    update["repositories"] = json!([]);
    assert!(save(&update).is_err());
    update["removeRepositories"] = json!(["o/second"]);
    update["repositories"] = json!(["O/THIRD"]);
    assert!(save(&update).is_err());
    assert_eq!(c.state().db.tasks(&second.id)?[0].title, "Keep this");
    update["repositories"] = json!([]);
    save(&update)?;
    c.idle();
    assert_eq!(c.state().db.group("one")?.len(), 1);
    assert!(c.state().db.tasks(&second.id)?.is_empty());
    Ok(())
}

#[test]
fn crash_requeues_an_agent_and_requires_confirmation_for_an_uncertain_merge() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("test.db");
    let f = flow(Source::Prs);
    {
        let db = Store::open(&path)?;
        db.save(&f)?;
        db.sync(&f.id, &[pr(1), approved(2)], false)?;
        db.start_run(&db.item("one", 1)?.unwrap(), "Review", "test")?;
        let i = db.item("one", 2)?.unwrap();
        db.mark(&i, "merge")?;
        db.start_run(&i, "merge", "")?;
    }
    let remote = Arc::new(Remote::default());
    let agent = FakeAgent(remote.clone(), |_: &Request, _: &Cancel| Ok(pass()));
    let e = Engine::new(
        Store::open(&path)?,
        remote.clone(),
        remote,
        Arc::new(agent),
        dir.path(),
    )?;
    let s = e.state();
    assert!(s.db.running()?.is_empty());
    assert!(!s.db.pending("one")?);
    let rows = s.db.overview(&f)?;
    assert!(rows[0].decision.reason.contains("Interrupted request"));
    assert!(rows[0].decision.action.is_none());
    assert_eq!(rows[1].decision.stage, Stage::Queue);
    Ok(())
}

#[test]
fn fallback_after_outage_and_missing_rules_preserve_every_assignment() -> Result<()> {
    let mut f = flow(Source::Prs);
    f.rule_files.push("AGENTS.md".into());
    f.steps[0].fallback = "other/model".into();
    let count = AtomicUsize::new(0);
    let rules = f.rules.clone();
    let c = Case::new(f, (1..=120).map(pr).collect(), move |r, _| {
        if r.step.model != "other/model" {
            bail!("usage limit");
        }
        let mut v = pass();
        let n = count.fetch_add(1, SeqCst);
        if n.is_multiple_of(7) {
            bail!(Fault::Agent("time limit".into()));
        }
        if !n.is_multiple_of(11) {
            v["rules"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"F1","status":"ok","note":""}));
        }
        Ok(v)
    })?;
    for _ in 0..75 {
        c.tick()?;
        assert!(c.state().running() <= 3);
        c.idle();
        if c.rows()?.iter().all(|r| r.decision.action.is_none()) {
            break;
        }
    }
    let rows = c.rows()?;
    assert_eq!(rows.len(), 120);
    assert!(
        rows.iter()
            .all(|r| matches!(r.decision.stage, Stage::Ready | Stage::Human))
    );
    assert!(
        rows.iter()
            .filter(|r| r.decision.stage == Stage::Ready)
            .count()
            > 100
    );
    for prompt in &*c.remote.prompts.lock().unwrap() {
        assert!(prompt.contains("Base rule"));
        assert!(rules.iter().all(|rule| prompt.contains(rule)));
    }
    assert!(c.writes().is_empty());
    Ok(())
}

#[test]
fn thousand_prs_recover_from_a_failed_scan_and_provider_quota_with_ten_slots() -> Result<()> {
    let mut f = flow(Source::Prs);
    f.limits.slots = 12;
    f.steps[0].fallback = "reserve".into();
    let c = Case::new(f.clone(), (1..=1000).map(pr).collect(), |r, _| {
        ensure!(r.step.model == "reserve", "usage limit");
        Ok(pass())
    })?;
    c.state().db.setting("maxAgents", &json!(10))?;
    c.state().finish_scan(&f, Err(anyhow::anyhow!("offline")))?;
    assert_eq!(c.state().db.flows()?[0].error.as_deref(), Some("offline"));
    c.svc.engine.scan("one")?;
    c.idle();
    assert!(c.state().db.flows()?[0].error.is_none());
    for _ in 0..102 {
        c.tick()?;
        assert!(c.state().running() <= 10);
        c.idle();
    }
    let rows = c.rows()?;
    assert_eq!(rows.len(), 1000);
    assert!(rows.iter().all(|r| r.decision.stage == Stage::Ready));
    assert!(c.state().db.running()?.is_empty());
    assert!(c.writes().is_empty());
    Ok(())
}
