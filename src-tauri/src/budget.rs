//! One rate-limit tracker per GitHub identity. Network I/O never holds the quota lock.
use crate::{Fault, clock_text, now, process::exec};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{process::Command, sync::Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pool {
    Rest,
    Graph,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Quota {
    remaining: i64,
    limit: i64,
    reset: i64,
}

struct State {
    rest: Option<Quota>,
    graph: Option<Quota>,
    retry: i64,
    backoff: i64,
    next_probe: i64,
}
impl Default for State {
    fn default() -> Self {
        Self {
            rest: None,
            graph: None,
            retry: 0,
            backoff: 60_000,
            next_probe: 0,
        }
    }
}
impl State {
    fn quota(&self, pool: Pool, t: i64) -> Option<Quota> {
        match pool {
            Pool::Rest => self.rest,
            Pool::Graph => self.graph,
        }
        .filter(|q| q.reset * 1000 > t)
    }
    fn pause(&self, pool: Pool, t: i64) -> Option<String> {
        let q = self.quota(pool, t).filter(|q| q.remaining * 100 <= q.limit);
        let until = self.retry.max(q.map_or(0, |q| q.reset * 1000));
        if until <= t {
            return None;
        }
        let name = if pool == Pool::Graph {
            "GraphQL"
        } else {
            "REST"
        };
        Some(format!(
            "GitHub {name} rate limit · Retrying at {}",
            clock_text(until)
        ))
    }
    fn observe(&mut self, pool: Pool, q: Quota, t: i64) {
        if q.limit <= 0 || q.reset <= 0 {
            return;
        }
        if let Some(old) = self.quota(pool, t)
            && (q.reset < old.reset || (q.reset == old.reset && q.remaining >= old.remaining))
        {
            return;
        }
        match pool {
            Pool::Rest => self.rest = Some(q),
            Pool::Graph => self.graph = Some(q),
        }
    }
    fn throttle(&mut self, t: i64) {
        if self.retry <= t {
            self.retry = t + self.backoff;
            self.backoff = (self.backoff * 2).min(15 * 60_000);
        }
    }
}
#[derive(Default)]
pub struct Budget(Mutex<State>);
impl Budget {
    pub fn pause(&self, pool: Pool) -> Option<String> {
        self.0.lock().unwrap().pause(pool, now())
    }
    pub fn snapshot(&self, identity: &str) -> Value {
        let s = self.0.lock().unwrap();
        let t = now();
        let report = |p| json!({"pause":s.pause(p,t),"quota":s.quota(p,t)});
        json!({"identity":identity,"core":report(Pool::Rest),"graphql":report(Pool::Graph)})
    }
    pub fn scan_delay(&self, cost: i64, flows: usize) -> i64 {
        let t = now();
        let Some(q) = self.0.lock().unwrap().quota(Pool::Graph, t) else {
            return 0;
        };
        let left = q.reset * 1000 - t;
        left.min(
            (2.0 * cost as f64 * flows as f64 * left as f64 / q.remaining.max(1) as f64).ceil()
                as i64,
        )
    }
    fn parse(&self, pool: Pool, response: String) -> String {
        if !response.starts_with("HTTP/") {
            return response;
        }
        let Some((headers, body)) = response
            .split_once("\r\n\r\n")
            .or_else(|| response.split_once("\n\n"))
        else {
            return response;
        };
        let header = |name: &str| {
            headers.lines().find_map(|h| {
                let (key, value) = h.split_once(':')?;
                if key.eq_ignore_ascii_case(name) {
                    value.trim().parse::<i64>().ok()
                } else {
                    None
                }
            })
        };
        if let (Some(remaining), Some(reset), Some(limit)) = (
            header("x-ratelimit-remaining"),
            header("x-ratelimit-reset"),
            header("x-ratelimit-limit"),
        ) {
            self.0.lock().unwrap().observe(
                pool,
                Quota {
                    remaining,
                    reset,
                    limit,
                },
                now(),
            );
        }
        body.into()
    }
    fn refresh(&self, mut cmd: Command) {
        let Ok(raw) = exec(cmd.args(["api", "rate_limit"]), "", 10) else {
            return;
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            return;
        };
        let mut s = self.0.lock().unwrap();
        for (pool, key) in [(Pool::Rest, "core"), (Pool::Graph, "graphql")] {
            if let Ok(q) = serde_json::from_value::<Quota>(v["resources"][key].clone())
                && q.limit > 0
            {
                match pool {
                    Pool::Rest => s.rest = Some(q),
                    Pool::Graph => s.graph = Some(q),
                }
            }
        }
    }
    pub fn needs_probe(&self) -> bool {
        let mut s = self.0.lock().unwrap();
        let t = now();
        if t < s.retry.max(s.next_probe)
            || (s.pause(Pool::Rest, t).is_none() && s.pause(Pool::Graph, t).is_none())
        {
            return false;
        }
        s.next_probe = t + 60_000;
        true
    }
    pub fn probe(&self, cmd: Command) {
        self.refresh(cmd);
    }
    pub fn request(
        &self,
        pool: Pool,
        make: impl Fn() -> Result<Command>,
        args: &[&str],
        body: &str,
        seconds: u64,
    ) -> Result<String> {
        if let Some(reason) = self.pause(pool) {
            bail!(Fault::Throttled(reason));
        }
        let response = exec(make()?.args(["api", "--include"]).args(args), body, seconds);
        match response {
            Ok(response) => {
                let mut s = self.0.lock().unwrap();
                if s.retry <= now() {
                    s.backoff = 60_000;
                }
                drop(s);
                Ok(self.parse(pool, response))
            }
            Err(error) => {
                let text = error.to_string().to_lowercase();
                if !["rate limit", "http 429", "abuse detection"]
                    .iter()
                    .any(|k| text.contains(k))
                {
                    return Err(error);
                }
                let t = now();
                let probe = {
                    let mut s = self.0.lock().unwrap();
                    let probe = t >= s.next_probe;
                    s.next_probe = t + 60_000;
                    probe
                };
                if probe && let Ok(cmd) = make() {
                    self.refresh(cmd);
                }
                let mut s = self.0.lock().unwrap();
                if s.pause(pool, t).is_none() {
                    s.throttle(t);
                }
                bail!(Fault::Throttled(
                    s.pause(pool, t)
                        .unwrap_or_else(|| "GitHub rate limit".into())
                ));
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn latest_quota_and_secondary_limits() {
        let b = Budget::default();
        let until = now() / 1000 + 120;
        for points in [5, 99] {
            assert_eq!(b.parse(Pool::Graph,format!("HTTP/2 200 OK\r\nX-RateLimit-Remaining: {points}\r\nx-ratelimit-limit: 500\r\nX-RateLimit-Reset: {until}\r\n\r\nbody")),"body");
        }
        assert!(b.pause(Pool::Graph).is_some());
        assert!(b.pause(Pool::Rest).is_none());
        assert!(b.scan_delay(2, 2) > 110_000);
        let mut s = b.0.lock().unwrap();
        s.throttle(10);
        s.rest = Some(Quota {
            remaining: 100,
            limit: 100,
            reset: 120,
        });
        assert!(s.pause(Pool::Rest, 59_000).is_some());
        assert!(s.pause(Pool::Rest, 60_010).is_none());
        s.throttle(70_000);
        assert_eq!(s.retry, 190_000);
    }
}
