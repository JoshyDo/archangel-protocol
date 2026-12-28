use super::Service;
use crate::{
    engine::State,
    http,
    model::Flow,
    store::{Entry, Settings, Workflow},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
    thread,
};

#[derive(Default)]
pub struct Notice {
    seen: VecDeque<String>,
    last: Option<i64>,
}
pub struct Summary {
    pub mine: usize,
    pub running: usize,
    pub flows: Vec<(String, String, bool)>,
    pub settings: Settings,
    pub notifications: Vec<(String, String, String)>,
}
impl Summary {
    pub fn active(&self) -> bool {
        self.running > 0 || self.flows.iter().any(|f| f.2)
    }
    fn announcement(&mut self, f: &Flow, fresh: usize) -> String {
        let body = if fresh == 1 {
            "One item needs your attention".to_owned()
        } else {
            format!("{fresh} items need your attention")
        };
        let note = format!("{}: {body}", f.name);
        if self.settings.notify {
            let title = if f.group.is_some() {
                format!("{} · {}", f.name, f.repo)
            } else {
                f.name.clone()
            };
            self.notifications.push((title, body, f.id.clone()));
        }
        note
    }
}
fn groups(s: &State, entries: &[Workflow]) -> Vec<(String, String, bool)> {
    entries
        .iter()
        .map(|w| &w.flow)
        .filter(|f| f.root() == f.id)
        .map(|f| {
            let draining = entries
                .iter()
                .any(|other| other.flow.root() == f.id && s.draining(&other.flow.id));
            (f.id.clone(), f.name.clone(), f.on || draining)
        })
        .collect()
}
fn deliver(service: &Service, notes: Vec<String>) {
    let engine = Arc::downgrade(&service.engine);
    thread::spawn(move || {
        if send(&notes.join("\n")).is_err()
            && let Some(e) = engine.upgrade()
        {
            let _ = e.state().db.event(
                "warn",
                "Signal delivery failed. Check the local signal-cli service on port 7583.",
                None,
                None,
            );
        }
    });
}
fn send(note: &str) -> Result<()> {
    let response:Value=http(15)?.post("http://127.0.0.1:7583/api/v1/rpc")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"send","params":{"noteToSelf":true,"message":format!("Archangel Protocol\n{note}")}}))
        .send()?.error_for_status()?.json()?;
    ensure!(response["error"].is_null(), "Signal unavailable");
    Ok(())
}
impl Notice {
    fn record(&mut self, rows: Vec<Entry>, known: &mut HashSet<String>) -> (usize, usize) {
        let mut count = 0;
        let mut fresh = 0;
        for r in rows.iter().filter(|r| r.decision.mine()) {
            count += 1;
            let key = format!(
                "{}#{}@{}:{:?}",
                r.item.flow, r.item.number, r.item.head, r.decision.stage
            );
            if known.insert(key.clone()) {
                self.seen.push_back(key);
                fresh += 1;
            }
        }
        (count, fresh)
    }
    fn event_notes(&mut self, events: &[Value], notes: &mut Vec<String>) {
        let counts = counts(events, self.last);
        self.last = events
            .first()
            .and_then(|v| v["id"].as_i64())
            .or(self.last)
            .or(Some(0));
        if counts.0 > 0 {
            notes.push(format!("Errors: {}", counts.0));
        }
        if counts.1 > 0 {
            notes.push(format!("Completed: {}", counts.1));
        }
    }
    pub fn summary(&mut self, service: &Service) -> Result<Summary> {
        let s = service.engine.state();
        let entries = s.db.flows()?;
        let mut result = Summary {
            mine: 0,
            running: s.running(),
            flows: groups(&s, &entries),
            settings: s.db.settings()?,
            notifications: Vec::new(),
        };
        let mut notes = Vec::new();
        let mut known = self.seen.iter().cloned().collect::<HashSet<_>>();
        for w in entries.iter().filter(|w| w.scanned.is_some()) {
            let f = &w.flow;
            let (mine, fresh) = self.record(s.db.overview(f)?, &mut known);
            result.mine += mine;
            if self.last.is_some() && f.on && fresh > 0 {
                notes.push(result.announcement(f, fresh));
            }
        }
        self.seen.drain(..self.seen.len().saturating_sub(5000));
        self.event_notes(&s.db.events()?, &mut notes);
        if result.settings.signal && !notes.is_empty() {
            deliver(service, notes);
        }
        Ok(result)
    }
}
// Only counts and workflow names leave the host.
fn counts(events: &[Value], last: Option<i64>) -> (usize, usize) {
    let mut errors = 0;
    let mut done = 0;
    for event in events
        .iter()
        .filter(|e| last.is_some_and(|id| e["id"].as_i64().is_some_and(|v| v > id)))
    {
        let msg = event["text"].as_str().unwrap_or("");
        if event["level"] == "error" {
            errors += 1;
        }
        if event["level"] == "ok"
            && (msg == "Merged"
                || msg
                    .strip_prefix("PR #")
                    .and_then(|s| s.strip_suffix(" opened"))
                    .is_some_and(|n| n.parse::<u64>().is_ok()))
        {
            done += 1;
        }
    }
    (errors, done)
}
#[test]
fn count_fresh_completions_only() {
    let v = [
        json!({"level":"error","id":1}),
        json!({"level":"ok","id":2,"text":"Merged"}),
        json!({"level":"ok","id":3,"text":"PR #4 opened"}),
        json!({"level":"ok","id":4,"text":"Review completed"}),
    ];
    assert_eq!(counts(&v, None), (0, 0));
    assert_eq!(counts(&v, Some(1)), (0, 2));
    assert_eq!(counts(&v, Some(0)), (1, 2));
}
