CREATE TABLE IF NOT EXISTS setting(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS flow(id TEXT PRIMARY KEY, data TEXT NOT NULL, base_red INTEGER NOT NULL DEFAULT 0, scanned INTEGER, error TEXT);
CREATE TABLE IF NOT EXISTS pr(flow TEXT, number INTEGER, head TEXT, head_seen INTEGER, data TEXT NOT NULL, PRIMARY KEY(flow, number));
CREATE TABLE IF NOT EXISTS run(id INTEGER PRIMARY KEY, flow TEXT, number INTEGER, head TEXT, pass TEXT, model TEXT, status TEXT,
  fail_kind TEXT, error TEXT, verdict TEXT, pid INTEGER, started INTEGER, beat INTEGER, ended INTEGER, step TEXT NOT NULL DEFAULT '',
  tokens INTEGER NOT NULL DEFAULT 0, out TEXT, usd REAL, savedBytes INTEGER NOT NULL DEFAULT 0, cached INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS run_pr ON run(flow, number, head);
CREATE INDEX IF NOT EXISTS run_flow_time ON run(flow, started);
CREATE INDEX IF NOT EXISTS run_active ON run(status) WHERE status='running';
CREATE TABLE IF NOT EXISTS mark(flow TEXT, number INTEGER, head TEXT, kind TEXT, PRIMARY KEY(flow, number, head, kind));
CREATE TABLE IF NOT EXISTS merged(flow TEXT, number INTEGER, title TEXT, url TEXT, ts INTEGER, PRIMARY KEY(flow, number));
CREATE TABLE IF NOT EXISTS event(id INTEGER PRIMARY KEY, ts INTEGER, level TEXT, flow TEXT, number INTEGER, text TEXT);
CREATE TABLE IF NOT EXISTS work(flow TEXT, number INTEGER, origin TEXT, head TEXT, sensitive INTEGER, PRIMARY KEY(flow, number));
CREATE TABLE IF NOT EXISTS task(flow TEXT, number INTEGER, title TEXT, body TEXT, created INTEGER, PRIMARY KEY(flow, number));
CREATE TABLE IF NOT EXISTS task_counter(flow TEXT PRIMARY KEY, number INTEGER NOT NULL);
