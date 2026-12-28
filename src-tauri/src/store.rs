use crate::{
    decide::{Decision, Facts, decide},
    model::*,
    now, shorten,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Params, Row, params, types::ValueRef};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub signal: bool,
    pub notify: bool,
    pub awake: bool,
    pub login: bool,
    pub background: bool,
    pub max_agents: usize,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            signal: false,
            notify: true,
            awake: true,
            login: false,
            background: true,
            max_agents: 6,
        }
    }
}

pub struct Workflow {
    pub flow: Flow,
    pub base_red: bool,
    pub scanned: Option<i64>,
    pub error: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub tokens_today: i64,
    pub tokens_total: i64,
    pub runs_today: i64,
    pub usd_today: f64,
    pub unknown_today: i64,
    pub saved_today: i64,
    pub done_today: i64,
    pub done_total: i64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub number: i64,
    pub title: String,
    pub body: String,
    pub created: i64,
}

pub struct Entry {
    pub item: Item,
    pub decision: Decision,
}

/// One connection owned by the scheduler. No process or network calls while inside a transaction.
pub struct Store(Connection);
impl Store {
    fn backup(db: &Connection, path: &Path) -> Result<()> {
        let parent = path.parent().context("Missing data directory")?;
        let backup = path.with_file_name("taktgeber-pre-v3.db");
        let file = tempfile::NamedTempFile::new_in(parent)?;
        db.backup(rusqlite::MAIN_DB, file.path(), None)?;
        let check = Connection::open(file.path())?;
        ensure!(
            check.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
            "Database backup failed verification"
        );
        drop(check);
        if backup.exists() {
            file.persist_noclobber(parent.join(format!("taktgeber-pre-v3-{}.db", now())))?;
        } else {
            file.persist_noclobber(backup)?;
        }
        Ok(())
    }
    fn upgrade_schema(&self) -> Result<()> {
        self.0.execute_batch(include_str!("schema.sql"))?;
        for (field, def) in [
            ("out", "TEXT"),
            ("usd", "REAL"),
            ("savedBytes", "INTEGER NOT NULL DEFAULT 0"),
            ("cached", "INTEGER NOT NULL DEFAULT 0"),
        ] {
            if !self.0.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('run') WHERE name=?)",
                [field],
                |r| r.get::<_, bool>(0),
            )? {
                self.0
                    .execute_batch(&format!("ALTER TABLE run ADD COLUMN {field} {def}"))?;
                if field == "out" {
                    self.0
                        .execute_batch("DELETE FROM pr; UPDATE flow SET scanned=NULL;")?;
                }
            }
        }
        Ok(())
    }
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        // Electron v2 doesn't know about archangel.lock. Keep it out of the scheduler's WAL.
        db.busy_timeout(std::time::Duration::from_millis(500))?;
        db.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT;")
            .context("Cannot take exclusive access to the workflow database. Quit any older version of the app first.")?;
        let legacy: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='flow')",
            [],
            |r| r.get(0),
        )?;
        let converted = legacy
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='setting')",
                [],
                |r| r.get::<_, bool>(0),
            )?
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM setting WHERE key='rustVersion')",
                [],
                |r| r.get::<_, bool>(0),
            )?;
        if legacy && !converted {
            Self::backup(&db, path)?;
        }
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")?;
        let store = Self(db);
        store.tx(|| {
            store.upgrade_schema()?;
            if !converted {
                if legacy {
                    // A first launch after upgrading must not publish work or signal a copied PID.
                    store.0.execute_batch(
                        "UPDATE run SET status='void',pid=NULL WHERE status='running';",
                    )?;
                    for entry in store.flows()? {
                        store.disable(&entry.flow)?;
                    }
                    store.event(
                        "info",
                        "Upgraded to Rust. Workflows are stopped. Review settings before starting.",
                        None,
                        None,
                    )?;
                }
                store.0.execute(
                    "INSERT OR REPLACE INTO setting VALUES('rustVersion','3')",
                    [],
                )?;
            }
            if store.personal_session()? {
                store.set_personal_session(false)?;
            }
            Ok(())
        })?;
        Ok(store)
    }

    // Persist only a recovery flag. A crash must never resume work as a different identity.
    fn personal_session(&self) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM setting WHERE key='stopOnRestart')",
            [],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn set_personal_session(&self, enabled: bool) -> Result<()> {
        self.tx(|| {
            for entry in self.flows()? {
                self.disable(&entry.flow)?;
            }
            self.0
                .execute("UPDATE flow SET scanned=NULL, error=NULL", [])?;
            if enabled {
                self.0.execute("UPDATE run SET status='void' WHERE status='failed' AND error='Waiting for organization installation' AND pass NOT IN ('merge','push','post','open')", [])?;
                self.0
                    .execute("INSERT INTO setting VALUES('stopOnRestart','true')", [])?;
            } else {
                self.0
                    .execute("DELETE FROM setting WHERE key='stopOnRestart'", [])?;
            }
            self.event(
                "info",
                if enabled {
                    "Personal GitHub session. Workflows stopped. Saved automation rules apply on start."
                } else {
                    "Personal session ended. Workflows stopped. GitHub App settings restored."
                },
                None,
                None,
            )?;
            Ok(())
        })
    }

    pub fn tx<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        if !self.0.is_autocommit() {
            return work();
        }
        let tx = self.0.unchecked_transaction()?;
        let v = work()?;
        tx.commit()?;
        Ok(v)
    }
    fn query<T>(
        &self,
        sql: &str,
        args: impl Params,
        read: impl Fn(&Row) -> Result<T>,
    ) -> Result<Vec<T>> {
        let mut stmt = self.0.prepare_cached(sql)?;
        let mut rows = stmt.query(args)?;
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            records.push(read(row)?);
        }
        Ok(records)
    }
    fn json_rows(&self, sql: &str, args: impl Params) -> Result<Vec<Value>> {
        self.query(sql, args, |row| {
            let mut obj = json!({});
            for (i, key) in row.as_ref().column_names().iter().enumerate() {
                obj[*key] = match row.get_ref(i)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => json!(n),
                    ValueRef::Real(n) => json!(n),
                    ValueRef::Text(s) => json!(std::str::from_utf8(s)?),
                    ValueRef::Blob(_) => anyhow::bail!("Unexpected blob in {key}"),
                };
            }
            Ok(obj)
        })
    }
    pub fn settings(&self) -> Result<Settings> {
        let mut v = json!(Settings::default());
        for r in self.json_rows("SELECT key,value FROM setting", [])? {
            if let Some(key) = r["key"].as_str()
                && let Some(field) = v.get_mut(key)
            {
                *field = serde_json::from_str(r["value"].as_str().context("Invalid setting")?)?;
            }
        }
        Ok(serde_json::from_value(v)?)
    }
    pub fn setting(&self, key: &str, v: &Value) -> Result<()> {
        let value = match key {
            "maxAgents" => json!(
                v.as_u64()
                    .or_else(|| v.as_str()?.parse().ok())
                    .context("Enter the number of agents")?
                    .clamp(1, 20)
            ),
            "notify" | "signal" | "awake" | "background" | "login" => {
                json!(v.as_bool().context("Expected on or off")?)
            }
            _ => anyhow::bail!("Unknown setting"),
        };
        self.0.execute(
            "INSERT OR REPLACE INTO setting VALUES(?,?)",
            params![key, value.to_string()],
        )?;
        Ok(())
    }
    pub fn flows(&self) -> Result<Vec<Workflow>> {
        self.query("SELECT * FROM flow ORDER BY rowid", [], |r| {
            Ok(Workflow {
                flow: Flow::upgrade(serde_json::from_str(&r.get::<_, String>("data")?)?)?,
                base_red: r.get("base_red")?,
                scanned: r.get("scanned")?,
                error: r.get("error")?,
            })
        })
    }
    pub fn flow(&self, id: &str) -> Result<Flow> {
        let data = self
            .0
            .query_row("SELECT data FROM flow WHERE id=?", [id], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
            .context("Workflow not found")?;
        Flow::upgrade(serde_json::from_str(&data)?)
    }
    pub fn group(&self, id: &str) -> Result<Vec<Flow>> {
        let flow = self.flow(id)?;
        Ok(self
            .flows()?
            .into_iter()
            .map(|x| x.flow)
            .filter(|x| x.root() == flow.root())
            .collect())
    }
    pub fn save(&self, f: &Flow) -> Result<()> {
        self.0.execute("INSERT INTO flow(id,data) VALUES(?,?) ON CONFLICT(id) DO UPDATE SET data=excluded.data",params![f.id,serde_json::to_string(f)?])?;
        Ok(())
    }
    fn clear_approvals(&self, id: &str) -> Result<()> {
        self.0.execute(
            "DELETE FROM mark WHERE flow=? AND kind IN ('merge','push','open','post')",
            [id],
        )?;
        Ok(())
    }
    pub fn disable(&self, f: &Flow) -> Result<()> {
        self.tx(|| {
            self.clear_approvals(&f.id)?;
            self.save(&Flow {
                on: false,
                ..f.clone()
            })
        })
    }
    pub fn update(&self, new: &Flow) -> Result<()> {
        let old = self.flow(&new.id)?;
        let review = |f: &Flow| {
            json!([
                f.base,
                f.review,
                f.steps
                    .iter()
                    .map(|s| (&s.name, &s.engine, &s.model, &s.fallback, &s.focus))
                    .collect::<Vec<_>>(),
                f.rules,
                f.rule_files
            ])
        };
        let changed = review(&old) != review(new);
        self.tx(|| {
            if changed || (old.economy.delta && !new.economy.delta) {
                ensure!(!self.running()?.iter().any(|r|r.flow==new.id),"Stop the workflow before changing the review settings.");
                self.0.execute("UPDATE run SET status='void' WHERE flow=? AND json_extract(verdict,'$.verdict')='approve' AND (? OR json_extract(verdict,'$.deltaFrom') IS NOT NULL)",params![new.id,changed])?;
            }
            self.clear_approvals(&new.id)?;
            self.save(&Flow{on:old.on,..new.clone()})
        })
    }
    pub fn remove(&self, id: &str) -> Result<()> {
        self.tx(|| {
            for t in [
                "pr",
                "run",
                "mark",
                "merged",
                "event",
                "work",
                "task",
                "task_counter",
            ] {
                self.0
                    .execute(&format!("DELETE FROM {t} WHERE flow=?"), [id])?;
            }
            self.0.execute("DELETE FROM flow WHERE id=?", [id])?;
            Ok(())
        })
    }
    pub fn scan_error(&self, id: &str, msg: &str) -> Result<()> {
        self.0
            .execute("UPDATE flow SET error=? WHERE id=?", params![msg, id])?;
        Ok(())
    }
    pub fn set_red(&self, id: &str, red: bool) -> Result<()> {
        self.0
            .execute("UPDATE flow SET base_red=? WHERE id=?", params![red, id])?;
        Ok(())
    }
    pub fn sync(&self, id: &str, items: &[Item], red: bool) -> Result<()> {
        self.tx(|| {
            let open: HashSet<_> = items.iter().map(|i| i.number).collect();
            for n in self.query("SELECT number FROM pr WHERE flow=?", [id], |r| {
                Ok(r.get::<_, i64>(0)?)
            })? {
                if !open.contains(&n) {
                    self.remove_item(id, n)?;
                }
            }
            for i in items {
                self.save_item(id, i)?;
            }
            self.0.execute(
                "UPDATE flow SET base_red=?, scanned=?, error=NULL WHERE id=?",
                params![red, now(), id],
            )?;
            Ok(())
        })
    }
    pub fn save_item(&self, id: &str, i: &Item) -> Result<()> {
        let mut item = i.clone();
        if i.origin.starts_with("new:")
            && let Some((head, sensitive)) = self
                .0
                .query_row(
                    "SELECT head,sensitive FROM work WHERE flow=? AND number=? AND origin=?",
                    params![id, i.number, i.origin],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
        {
            item.head = head;
            item.flow = id.to_owned();
            item.sensitive = sensitive || self.sensitive_build(&item)?;
        }
        item.body.clear();
        for t in item.human_threads.iter_mut().chain(&mut item.bot_threads) {
            t.text.clear();
            t.line = None;
            t.path.clear();
        }
        self.0.prepare_cached("INSERT INTO pr(flow,number,head,head_seen,data) VALUES(?,?,?,?,?) ON CONFLICT(flow,number) DO UPDATE SET
            head_seen=CASE WHEN pr.head=excluded.head THEN pr.head_seen ELSE excluded.head_seen END,head=excluded.head,data=excluded.data")?
            .execute(params![id,item.number,item.head,now(),serde_json::to_string(&item)?])?;
        Ok(())
    }
    fn sensitive_build(&self, item: &Item) -> Result<bool> {
        let flow = self.flow(&item.flow)?;
        let builds = self.builds(item)?;
        Ok(builds.is_empty()
            || builds
                .iter()
                .any(|w| w.files.is_empty() || w.files.iter().any(|p| flow.sensitive(p))))
    }
    // An edited issue can have several unrelated builds under the same number.
    pub fn builds(&self, item: &Item) -> Result<Vec<Work>> {
        let rows = self.query(
            "SELECT head,out FROM run WHERE flow=? AND number=?
             AND status='done' AND out IS NOT NULL ORDER BY id DESC",
            params![item.flow, item.number],
            |r| {
                let out: String = r.get(1)?;
                Ok((r.get::<_, String>(0)?, serde_json::from_str::<Work>(&out)?))
            },
        )?;
        let mut head = item.head.clone();
        let mut builds = Vec::new();
        for (parent, work) in rows {
            if work.commit.as_ref() != Some(&head) {
                continue;
            }
            builds.push(work);
            head = parent;
            if head == item.origin {
                builds.reverse();
                return Ok(builds);
            }
        }
        Ok(Vec::new())
    }
    fn read_item(r: &Row) -> Result<Item> {
        let mut item: Item = serde_json::from_str(&r.get::<_, String>("data")?)?;
        item.flow = r.get("flow")?;
        item.head_seen = r.get("head_seen")?;
        Ok(item)
    }
    pub fn item(&self, id: &str, n: i64) -> Result<Option<Item>> {
        Ok(self
            .query(
                "SELECT * FROM pr WHERE flow=? AND number=?",
                params![id, n],
                Self::read_item,
            )?
            .pop())
    }
    pub fn items(&self, id: &str) -> Result<Vec<Item>> {
        self.query(
            "SELECT * FROM pr WHERE flow=? ORDER BY number DESC",
            [id],
            Self::read_item,
        )
    }
    pub fn remove_item(&self, id: &str, n: i64) -> Result<()> {
        self.0
            .execute("DELETE FROM pr WHERE flow=? AND number=?", params![id, n])?;
        Ok(())
    }
    pub fn adopt(&self, i: &Item, head: &str, sensitive: bool) -> Result<()> {
        self.tx(|| {
            if let Some(before) = self.item(&i.flow, i.number)?
                && before.head == i.head
            {
                self.0.execute(
                    "INSERT OR REPLACE INTO work VALUES(?,?,?,?,?)",
                    params![i.flow, i.number, i.origin, head, i.sensitive || sensitive],
                )?;
                self.save_item(&i.flow, &before)?;
            }
            Ok(())
        })
    }
    pub fn tasks(&self, id: &str) -> Result<Vec<Task>> {
        self.query(
            "SELECT number,title,body,created FROM task WHERE flow=? ORDER BY number",
            [id],
            |r| {
                Ok(Task {
                    number: r.get(0)?,
                    title: r.get(1)?,
                    body: r.get(2)?,
                    created: r.get(3)?,
                })
            },
        )
    }
    pub fn add_task(&self, id: &str, title: &str, body: &str) -> Result<i64> {
        self.tx(||{
            let n=self.0.query_row("SELECT COALESCE(MAX(number),0)+1 FROM (
                SELECT number FROM task WHERE flow=?1 UNION ALL SELECT number FROM run WHERE flow=?1 UNION ALL
                SELECT number FROM merged WHERE flow=?1 UNION ALL SELECT number FROM mark WHERE flow=?1 UNION ALL SELECT number FROM task_counter WHERE flow=?1)",[id],|r|r.get::<_,i64>(0))?;
            self.0.execute("INSERT INTO task VALUES(?,?,?,?,?)",params![id,n,title,body,now()])?;
            self.0.execute("INSERT OR REPLACE INTO task_counter VALUES(?,?)",params![id,n])?;
            Ok(n)
        })
    }
    pub fn edit_task(&self, id: &str, n: i64, title: &str, body: &str) -> Result<()> {
        self.tx(|| {
            ensure!(
                self.0.execute(
                    "UPDATE task SET title=?,body=? WHERE flow=? AND number=?",
                    params![title, body, id, n]
                )? == 1,
                "Unknown task"
            );
            self.reset(id, n)
        })
    }
    pub fn remove_task(&self, id: &str, n: i64) -> Result<()> {
        self.tx(|| {
            self.0
                .execute("DELETE FROM task WHERE flow=? AND number=?", params![id, n])?;
            self.remove_item(id, n)
        })
    }

    fn read_run(r: &Row) -> Result<Run> {
        Ok(Run {
            id: r.get("id")?,
            flow: r.get("flow")?,
            number: r.get("number")?,
            head: r.get("head")?,
            pass: r.get("pass")?,
            model: r.get::<_, Option<String>>("model")?.unwrap_or_default(),
            status: r.get("status")?,
            fail_kind: r.get("fail_kind")?,
            error: r.get("error")?,
            verdict: r
                .get::<_, Option<String>>("verdict")?
                .map(|v| serde_json::from_str(&v))
                .transpose()?,
            out: r
                .get::<_, Option<String>>("out")?
                .map(|v| serde_json::from_str(&v))
                .transpose()?,
            pid: r.get("pid")?,
            started: r.get("started")?,
            beat: r.get::<_, Option<i64>>("beat")?.unwrap_or_default(),
            ended: r.get("ended")?,
            step: r.get("step")?,
            tokens: r.get("tokens")?,
            usd: r.get("usd")?,
            saved_bytes: r.get("savedBytes")?,
            cached: r.get("cached")?,
        })
    }
    pub fn runs(&self, i: &Item) -> Result<Vec<Run>> {
        self.query(
            "SELECT * FROM run WHERE flow=? AND number=? AND head=? AND status<>'void' ORDER BY id",
            params![i.flow, i.number, i.head],
            Self::read_run,
        )
    }
    pub fn history(&self, id: &str, n: i64) -> Result<Vec<Run>> {
        self.query("SELECT * FROM run WHERE flow=? AND number=? AND status<>'void' ORDER BY id DESC LIMIT 40",params![id,n],Self::read_run)
    }
    pub fn running(&self) -> Result<Vec<Run>> {
        self.query(
            "SELECT * FROM run WHERE status='running' ORDER BY id",
            [],
            Self::read_run,
        )
    }
    pub fn recent(&self, id: &str) -> Result<Vec<Value>> {
        self.json_rows("SELECT id,number,model,pass,status,started,ended,tokens,usd,savedBytes FROM run WHERE flow=? AND model<>'' AND ended IS NOT NULL ORDER BY ended DESC LIMIT 20",[id])
    }
    pub fn efficiency(&self, id: &str) -> Result<Vec<Value>> {
        self.json_rows("SELECT pass,model,COUNT(*) runs,SUM(tokens) tokens,SUM(CASE WHEN status IN ('failed','void') THEN tokens ELSE 0 END) discarded,
            SUM(savedBytes) saved,SUM(cached) cached FROM run WHERE flow=? AND model<>'' AND started>=? GROUP BY pass,model ORDER BY tokens DESC",params![id,now()-86_400_000])
    }
    pub fn start_run(&self, i: &Item, pass: &str, model: &str) -> Result<i64> {
        let t = now();
        self.0.execute("INSERT INTO run(flow,number,head,pass,model,status,started,beat,step) VALUES(?,?,?,?,?,'running',?,?,'Checking current status')",params![i.flow,i.number,i.head,pass,model,t,t])?;
        Ok(self.0.last_insert_rowid())
    }
    pub fn progress(
        &self,
        id: i64,
        step: Option<&str>,
        tokens: Option<i64>,
        usd: Option<f64>,
        cached: Option<i64>,
    ) -> Result<()> {
        self.0.prepare_cached("UPDATE run SET beat=?,step=COALESCE(?,step),tokens=COALESCE(?,tokens),usd=CASE WHEN ? IS NULL THEN usd ELSE ? END,cached=COALESCE(?,cached) WHERE id=? AND status='running'")?
            .execute(params![now(),step,tokens,tokens,usd,cached,id])?;
        Ok(())
    }
    pub fn started(&self, id: i64, pid: u32, saved: usize) -> Result<()> {
        self.0.execute(
            "UPDATE run SET pid=?,savedBytes=? WHERE id=? AND status='running'",
            params![pid, saved as i64, id],
        )?;
        Ok(())
    }
    pub fn finish(&self, id: i64, verdict: Option<&Verdict>, out: Option<&Work>) -> Result<()> {
        self.0.execute("UPDATE run SET status='done',verdict=?,out=?,ended=?,pid=NULL WHERE id=? AND status='running'",
            params![verdict.map(serde_json::to_string).transpose()?,out.map(serde_json::to_string).transpose()?,now(),id])?;
        Ok(())
    }
    pub fn failed(&self, id: i64, kind: &str, error: &str) -> Result<()> {
        self.0.execute(
            "UPDATE run SET status='failed',fail_kind=?,error=?,ended=?,pid=NULL WHERE id=?",
            params![kind, error, now(), id],
        )?;
        Ok(())
    }
    pub fn void(&self, id: i64) -> Result<()> {
        self.0.execute(
            "UPDATE run SET status='void',ended=?,pid=NULL WHERE id=? AND status='running'",
            params![now(), id],
        )?;
        Ok(())
    }
    pub fn pushed(&self, id: i64) -> Result<()> {
        self.0.execute(
            "UPDATE run SET out=json_set(out,'$.pushed',json('true')) WHERE id=?",
            [id],
        )?;
        Ok(())
    }
    pub fn reset(&self, id: &str, n: i64) -> Result<()> {
        self.tx(||{
            self.0.execute("UPDATE run SET status='void' WHERE flow=? AND number=? AND status IN ('done','failed')",params![id,n])?;
            for t in ["mark","work","merged"] {self.0.execute(&format!("DELETE FROM {t} WHERE flow=? AND number=?"),params![id,n])?;}
            if let Some(mut item)=self.item(id,n)? {
                item.head=item.origin.clone();
                if item.origin.starts_with("new:"){item.sensitive=false;}
                self.save_item(id,&item)?;
            }
            Ok(())
        })
    }
    pub fn mark(&self, i: &Item, kind: &str) -> Result<()> {
        self.tx(||{
            if kind=="fix"{self.unmark(i,"nofix")?;}
            if kind=="nofix"{
                for m in ["fix","push"] {self.unmark(i,m)?;}
                self.0.execute("UPDATE run SET status='void' WHERE flow=? AND number=? AND head=? AND pass IN ('Fix','push') AND status<>'running'",params![i.flow,i.number,i.head])?;
            }
            self.0.execute("INSERT OR REPLACE INTO mark VALUES(?,?,?,?)",params![i.flow,i.number,i.head,kind])?;Ok(())
        })
    }
    pub fn unmark(&self, i: &Item, kind: &str) -> Result<()> {
        self.0.execute(
            "DELETE FROM mark WHERE flow=? AND number=? AND head=? AND kind=?",
            params![i.flow, i.number, i.head, kind],
        )?;
        Ok(())
    }
    pub fn marked(&self, i: &Item, kind: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM mark WHERE flow=? AND number=? AND head=? AND kind=?)",
            params![i.flow, i.number, i.head, kind],
            |r| r.get(0),
        )?)
    }
    pub fn pending(&self, id: &str) -> Result<bool> {
        Ok(self.0.query_row("SELECT EXISTS(SELECT 1 FROM mark JOIN pr USING(flow,number,head) WHERE flow=? AND kind IN ('merge','open','post','push'))",[id],|r|r.get(0))?)
    }
    pub fn add_done(&self, i: &Item, url: &str) -> Result<()> {
        self.0.execute(
            "INSERT OR REPLACE INTO merged VALUES(?,?,?,?,?)",
            params![i.flow, i.number, i.title, url, now()],
        )?;
        Ok(())
    }
    pub fn done(&self, id: &str) -> Result<Vec<Value>> {
        self.json_rows(
            "SELECT number,title,url,ts FROM merged WHERE flow=? ORDER BY ts DESC LIMIT 30",
            [id],
        )
    }
    pub fn stats(&self, id: &str) -> Result<Stats> {
        let day: i64 = self.0.query_row(
            "SELECT unixepoch('now','localtime','start of day','utc')*1000",
            [],
            |r| r.get(0),
        )?;
        let mut s=self.0.query_row("SELECT COALESCE(SUM(tokens),0),COALESCE(SUM(tokens) FILTER(WHERE started>=?1),0),
            COUNT(*) FILTER(WHERE started>=?1 AND status='done'),COALESCE(SUM(usd) FILTER(WHERE started>=?1),0),
            COUNT(*) FILTER(WHERE started>=?1 AND usd IS NULL AND tokens>0),COALESCE(SUM(savedBytes) FILTER(WHERE started>=?1),0)
            FROM run WHERE flow=?2",params![day,id],|r|Ok(Stats{tokens_total:r.get(0)?,tokens_today:r.get(1)?,runs_today:r.get(2)?,usd_today:r.get(3)?,unknown_today:r.get(4)?,saved_today:r.get(5)?,..Default::default()}))?;
        (s.done_total, s.done_today) = self.0.query_row(
            "SELECT COUNT(*),COUNT(*) FILTER(WHERE ts>=?) FROM merged WHERE flow=?",
            params![day, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(s)
    }
    pub fn event(&self, level: &str, text: &str, flow: Option<&str>, n: Option<i64>) -> Result<()> {
        self.0.execute(
            "INSERT INTO event(ts,level,flow,number,text) VALUES(?,?,?,?,?)",
            params![now(), level, flow, n, shorten(text, 500)],
        )?;
        self.0.execute(
            "DELETE FROM event WHERE id <= (SELECT MAX(id) FROM event)-2000",
            [],
        )?;
        Ok(())
    }
    pub fn events(&self) -> Result<Vec<Value>> {
        self.json_rows("SELECT * FROM event ORDER BY id DESC LIMIT 200", [])
    }

    pub fn facts(&self, f: &Flow) -> Result<HashMap<i64, Facts>> {
        let mut facts = HashMap::<i64, Facts>::new();
        let personal = self.personal_session()?;
        let time = now();
        let hold=if !f.pr(){None}
            else if self.0.query_row("SELECT base_red FROM flow WHERE id=?",[&f.id],|r|r.get::<_,bool>(0))? {Some("Default branch CI failed".to_owned())}
            else if f.limits.merges_per_hour>0 && self.0.query_row("SELECT COUNT(*) FROM merged m JOIN flow f ON f.id=m.flow WHERE COALESCE(json_extract(f.data,'$.group'),f.id)=? AND ts>=?",params![f.root(),time-3_600_000],|r|r.get::<_,i64>(0))?>=f.limits.merges_per_hour {Some("Hourly limit reached".to_owned())} else {None};
        for (n,fixes,finished) in self.query("SELECT p.number,
            (SELECT COUNT(*) FROM run r WHERE r.flow=p.flow AND r.number=p.number AND pass='Fix' AND status='done' AND json_extract(out,'$.commit') IS NOT NULL),
            EXISTS(SELECT 1 FROM merged m WHERE m.flow=p.flow AND m.number=p.number) FROM pr p WHERE p.flow=?",[&f.id],|r|Ok((r.get(0)?,r.get::<_,i64>(1)? as usize,r.get::<_,bool>(2)?)))? {
            facts.insert(n,Facts{fixes,finished:!f.pr()&&finished,hold:hold.clone(),now:time,personal,..Default::default()});
        }
        for (n,k) in self.query("SELECT m.number,m.kind FROM mark m JOIN pr p USING(flow,number) WHERE m.flow=? AND (m.head=p.head OR (m.kind IN ('pick','skip') AND m.head=json_extract(p.data,'$.origin')))",[&f.id],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?)))?{
            facts.entry(n).or_default().marks.insert(k);
        }
        Ok(facts)
    }
    pub fn overview(&self, f: &Flow) -> Result<Vec<Entry>> {
        let mut by_number = HashMap::<i64, Vec<Run>>::new();
        for r in self.query("SELECT run.* FROM run JOIN pr USING(flow,number,head) WHERE flow=? AND status<>'void' ORDER BY run.id",[&f.id],Self::read_run)? {
            by_number.entry(r.number).or_default().push(r);
        }
        let facts = self.facts(f)?;
        self.items(&f.id)?
            .into_iter()
            .map(|item| {
                let runs = by_number.get(&item.number).map_or(&[][..], Vec::as_slice);
                Ok(Entry {
                    decision: decide(
                        &item,
                        runs,
                        f,
                        facts
                            .get(&item.number)
                            .context("Item changed during read")?,
                    ),
                    item,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn another_scheduler_cannot_migrate_or_write_a_live_profile() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("taktgeber.db");
        let other = Connection::open(&path)?;
        other.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE flow(id TEXT PRIMARY KEY,data TEXT NOT NULL,base_red INTEGER NOT NULL DEFAULT 0,scanned INTEGER,error TEXT);")?;
        assert!(Store::open(&path).is_err());
        assert!(!dir.path().join("taktgeber-pre-v3.db").exists());
        drop(other);
        let app = Store::open(&path)?;
        let other = Connection::open(&path)?;
        other.busy_timeout(std::time::Duration::ZERO)?;
        assert!(other.execute_batch("BEGIN IMMEDIATE; ROLLBACK;").is_err());
        drop(app);
        other.execute_batch("BEGIN IMMEDIATE; ROLLBACK;")?;
        Ok(())
    }
    #[test]
    fn reopening_after_a_personal_session_stops_and_forgets_all_publish_clicks() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("session.db");
        let db = Store::open(&path)?;
        let mut f = Flow::new("f", Source::Prs, "o/r");
        f.then.merge = "auto".into();
        db.save(&f)?;
        db.set_personal_session(true)?;
        f.on = true;
        db.save(&f)?;
        let item = Item {
            flow: f.id.clone(),
            number: 7,
            head: "h".into(),
            origin: "h".into(),
            ..Default::default()
        };
        db.sync("f", std::slice::from_ref(&item), false)?;
        for kind in ["merge", "push", "post", "open", "posted"] {
            db.mark(&item, kind)?;
        }
        assert!(db.pending("f")?);
        drop(db);
        let db = Store::open(&path)?;
        assert!(!db.personal_session()? && !db.pending("f")? && !db.flow("f")?.on);
        assert!(db.marked(&item, "posted")?);
        assert!(db.flows()?[0].scanned.is_none());
        assert_eq!(db.flow("f")?.then.merge, "auto");
        Ok(())
    }
    #[test]
    fn migration_keeps_history_and_stops_once() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = tmp.path().join("taktgeber.db");
        let db = Connection::open(&p)?;
        db.execute_batch("CREATE TABLE flow(id TEXT PRIMARY KEY,data TEXT NOT NULL,base_red INTEGER NOT NULL DEFAULT 0,scanned INTEGER,error TEXT);
            CREATE TABLE run(id INTEGER PRIMARY KEY,flow TEXT,number INTEGER,head TEXT,pass TEXT,model TEXT,status TEXT,fail_kind TEXT,error TEXT,verdict TEXT,pid INTEGER,started INTEGER,beat INTEGER,ended INTEGER,step TEXT NOT NULL DEFAULT '',tokens INTEGER NOT NULL DEFAULT 0);
            INSERT INTO flow VALUES('f','{\"id\":\"f\",\"source\":\"prs\",\"repo\":\"o/r\",\"on\":true}',0,42,NULL);
            INSERT INTO run(flow,number,head,pass,status,started,tokens) VALUES('f',1,'h','Review','done',20,1234);")?;
        drop(db);
        let db = Store::open(&p)?;
        let mut f = db.flow("f")?;
        assert!(!f.on && db.flows()?[0].scanned.is_none());
        assert_eq!(db.stats("f")?.tokens_total, 1234);
        assert!(tmp.path().join("taktgeber-pre-v3.db").exists());
        f.on = true;
        db.save(&f)?;
        drop(db);
        assert!(Store::open(&p)?.flow("f")?.on);
        Ok(())
    }
    #[test]
    fn build_history_includes_earlier_sensitive_changes_beyond_the_ui_limit() -> Result<()> {
        let db = Store::open(Path::new(":memory:"))?;
        let mut f = Flow::new("one", Source::Tasks, "o/r");
        db.save(&f)?;
        let mut item = Item {
            flow: f.id.clone(),
            number: 1,
            origin: "new:1".into(),
            head: "new:1".into(),
            ..Default::default()
        };
        db.save_item(&f.id, &item)?;
        for (pass, head, file) in [(BUILD, "first", "private/a"), (FIX, "second", "b")] {
            let id = db.start_run(&item, pass, "model")?;
            let work = Work {
                commit: Some(head.into()),
                files: vec![file.into()],
                ..Default::default()
            };
            db.finish(id, None, Some(&work))?;
            db.adopt(&item, head, false)?;
            item = db.item(&f.id, 1)?.unwrap();
        }
        for _ in 0..40 {
            db.finish(db.start_run(&item, "Review", "model")?, None, None)?;
        }
        assert_eq!(db.builds(&item)?.len(), 2);
        assert!(!item.sensitive);
        f.then.sensitive_paths.push("private/".into());
        db.update(&f)?;
        db.save_item(&f.id, &item)?;
        assert!(db.item(&f.id, 1)?.unwrap().sensitive);
        item.origin = "new:2".into();
        assert!(db.builds(&item)?.is_empty());
        Ok(())
    }

    #[test]
    fn heads_settings_and_tasks() -> Result<()> {
        let db = Store::open(Path::new(":memory:"))?;
        let mut f = Flow::new("f", Source::Prs, "o/r");
        db.save(&f)?;
        let mut i = Item {
            flow: f.id.clone(),
            head: "h".into(),
            origin: "h".into(),
            number: 1,
            body: "private".into(),
            ..Default::default()
        };
        db.sync("f", &[i.clone()], false)?;
        db.mark(&i, "merge")?;
        assert!(db.item("f", 1)?.unwrap().body.is_empty());
        let id = db.start_run(&i, "Review", "model")?;
        db.progress(id, None, Some(12), Some(0.1), Some(30))?;
        db.finish(
            id,
            Some(&Verdict {
                verdict: "approve".into(),
                ..Default::default()
            }),
            None,
        )?;
        f.rules.push("changed".into());
        db.update(&f)?;
        assert!(db.runs(&i)?.is_empty());
        assert_eq!(db.stats("f")?.tokens_today, 12);
        assert!(!db.facts(&f)?[&1].has("merge"));
        db.mark(&i, "push")?;
        i.head = "new".into();
        db.save_item("f", &i)?;
        assert!(!db.facts(&f)?[&1].has("push"));
        db.setting("maxAgents", &json!("38"))?;
        assert_eq!(db.settings()?.max_agents, 20);
        assert_eq!(db.add_task("t", "Task", "")?, 1);
        db.remove_task("t", 1)?;
        assert_eq!(db.add_task("t", "Another", "")?, 2);
        Ok(())
    }
}
