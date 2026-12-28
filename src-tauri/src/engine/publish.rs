use super::*;
use crate::assignment::{comment, pr_text};

enum Published {
    Merged,
    Posted,
    Pushed(i64),
    Opened(github::Pull),
}
impl Engine {
    pub(super) fn start_write(
        self: &Arc<Self>,
        s: &mut State,
        f: &Flow,
        i: &Item,
        a: &Action,
    ) -> Result<()> {
        let cancel = Cancel::default();
        s.writing = Some(Job {
            flow: f.id.clone(),
            number: i.number,
            cancel: cancel.clone(),
            output: VecDeque::new(),
        });
        let (me, f, i, a) = (self.clone(), f.clone(), i.clone(), a.clone());
        let result = thread::Builder::new()
            .name("publish".into())
            .spawn(move || {
                let mut run = None;
                let result = guarded(|| me.write(&f, &i, &a, &cancel, &mut run));
                let mut s = me.state();
                if let Err(e) = result
                    && let Err(problem) = s.write_error(&i, a.write().unwrap(), run, e)
                {
                    let _ =
                        s.db.event("error", &message(&problem), Some(&i.flow), Some(i.number));
                }
                s.writing = None;
                let _ = s.finish_drain(&f.id);
            });
        if let Err(e) = result {
            s.writing = None;
            return Err(e.into());
        }
        Ok(())
    }

    fn write(
        &self,
        f: &Flow,
        old: &Item,
        a: &Action,
        cancel: &Cancel,
        run: &mut Option<i64>,
    ) -> Result<()> {
        let pass = a.write().context("Unknown GitHub operation")?;
        cancel.check()?;
        let current = self.fetch(f, old.number)?;
        let (i, runs, id) = {
            let mut s = self.state();
            cancel.check()?;
            let item = s.refresh(f, old.number, current)?;
            let runs = s.confirm(f, old, &item, a, None)?;
            if *a == Action::Merge && item.mergeable != "MERGEABLE" {
                s.later.insert((f.id.clone(), item.number), now() + 15_000);
                return Ok(());
            }
            // A crash after sending must leave a durable indication of an uncertain outcome.
            let id = s.db.start_run(&item, pass, "")?;
            *run = Some(id);
            (item, runs, id)
        };
        cancel.check()?;
        let published = self.publish(f, &i, a, &runs, cancel)?;
        self.state().published(&i, pass, id, published)?;
        *run = None;
        if *a == Action::Push && !cancel.stopped() {
            match self.fetch(f, i.number) {
                Ok(current) => {
                    let _ = self.state().refresh(f, i.number, current);
                }
                Err(e) if !throttled(&e) => self.state().db.scan_error(&f.id, &message(&e))?,
                _ => {}
            }
        }
        Ok(())
    }

    fn publish(
        &self,
        f: &Flow,
        i: &Item,
        a: &Action,
        runs: &[Run],
        cancel: &Cancel,
    ) -> Result<Published> {
        Ok(match a {
            Action::Merge => {
                self.gh.merge(i, &f.merge_method)?;
                Published::Merged
            }
            Action::Post => {
                let (r, v) = runs
                    .iter()
                    .filter(|r| r.status == "done")
                    .find_map(|r| {
                        r.verdict
                            .as_ref()
                            .filter(|v| v.verdict == "changes")
                            .map(|v| (r, v))
                    })
                    .context("No findings to post")?;
                self.gh.comment(i, &comment(&r.pass, v))?;
                Published::Posted
            }
            Action::Push => {
                let (r, out) = crate::decide::fix_patch(runs).context("No fix available")?;
                self.ws.push(
                    &f.repo,
                    out.commit.as_ref().unwrap(),
                    &i.head_repo,
                    &i.head_ref,
                    cancel,
                )?;
                Published::Pushed(r.id)
            }
            Action::Open => {
                let branch = if f.source == Source::Issues {
                    format!("taktgeber/issue-{}", i.number)
                } else {
                    format!("taktgeber/aufgabe-{}-{}", i.number, f.id)
                };
                let builds = self.state().db.builds(i)?;
                let (title, body) = pr_text(f, i, &builds)?;
                self.ws
                    .push(&f.repo, &i.head, &f.push_repo, &branch, cancel)?;
                cancel.check()?;
                Published::Opened(self.gh.open_pr(f, &branch, &title, &body)?)
            }
            _ => bail!("Unknown GitHub operation"),
        })
    }
}
impl State {
    fn published(&mut self, i: &Item, pass: &str, id: i64, published: Published) -> Result<()> {
        self.record_refresh(&i.flow, i.number);
        self.db.tx(|| {
            self.db.void(id)?;
            self.db.unmark(i, pass)?;
            let text = match published {
                Published::Merged => {
                    self.db.add_done(i, &i.url)?;
                    self.db.remove_item(&i.flow, i.number)?;
                    "Merged".into()
                }
                Published::Posted => {
                    self.db.mark(i, "posted")?;
                    "Findings posted".into()
                }
                Published::Pushed(patch) => {
                    self.db.pushed(patch)?;
                    "Fix pushed. Restarting review.".into()
                }
                Published::Opened(pr) => {
                    self.db.add_done(i, &pr.url)?;
                    format!("PR #{} opened", pr.number)
                }
            };
            self.db.event("ok", &text, Some(&i.flow), Some(i.number))
        })
    }
    fn write_error(
        &mut self,
        i: &Item,
        pass: &str,
        run: Option<i64>,
        error: anyhow::Error,
    ) -> Result<()> {
        let msg = message(&error);
        if throttled(&error) {
            if let Some(id) = run {
                self.db.void(id)?;
            }
            return Ok(());
        }
        if let Some(id) = run {
            return self.db.tx(|| {
                self.db.unmark(i, pass)?;
                self.db.failed(id, "agent", &msg)?;
                self.db.event(
                    "error",
                    &format!("{pass} failed: {msg}"),
                    Some(&i.flow),
                    Some(i.number),
                )
            });
        }
        if matches!(
            error.downcast_ref::<Fault>(),
            Some(Fault::Moved | Fault::Stopped)
        ) {
            self.db.unmark(i, pass)?;
            self.db.event(
                "warn",
                &format!("{pass} canceled: revision or workflow changed"),
                Some(&i.flow),
                Some(i.number),
            )
        } else {
            self.later
                .insert((i.flow.clone(), i.number), now() + 60_000);
            self.db.scan_error(&i.flow, &msg)
        }
    }
}
