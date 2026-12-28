"use strict";
const LN = { ready: "Ready", patch: "Review fix", findings: "Findings", human: "Needs you", wait: "Waiting", ci: "CI running", queue: "Queued", review: "In review", build: "Building", done: "Done" };
const LV = { ready: "ok", patch: "info", findings: "warn", human: "error", ci: "info", review: "ok", build: "ok", done: "ok" };
const YOU = ["ready", "patch", "findings", "human"];
const mineOf = (f) => f.items.filter((p) => YOU.includes(p.stage)).sort((a, b) => YOU.indexOf(a.stage) - YOU.indexOf(b.stage));

function itemRow(p, right = "") {
  const sub = [p.author, p.lines && `${de(p.lines)} lines`, p.bot && `${p.bot} bot findings`, p.sensitive && "sensitive path"].filter(Boolean).map(esc).join(" · ");
  return `<button data-item="${p.number}"><span class="dim num nr">#${p.number}</span><span class="grow"><span class="hi cut" style="display:block">${esc(p.title)}</span><span class="dim sm">${sub}</span></span>${right}</button>`;
}
function fold(key, title, items) {
  if (!items.length) return "";
  const on = unfolded.has(key);
  return `<details class="card" data-key="${esc(key)}" ${on ? "open" : ""}><summary><span class="grow">${esc(title)}</span><span class="dim num">${items.length}</span><span class="chev">${I("chev")}</span></summary>${when(on, () => `<div class="list">${each(items, (p) => itemRow(p))}</div>`)}</details>`;
}
function runningCard(f, r, phases) {
  const quiet = S.now - r.beat, pass = PASS[r.pass] ?? r.pass, all = phases.includes(pass) ? phases : [pass, ...phases], at = all.indexOf(pass);
  const info = quiet > 60000 ? `<span style="color:var(--orange)">silent for ${dur(quiet)}</span>` : "active";
  const state = (j) => (j < at ? "done" : j === at ? "now" : "");
  return `<div class="card pad"><div class="row"><div class="grow"><button class="hi cut b" data-item="${r.number}">#${r.number} ${esc(f.items.find((p) => p.number === r.number)?.title)}</button><div class="dim sm cut">${esc(r.step)}</div></div>
    <div class="sm num" style="text-align:right">${dur(S.now - r.started)}<div class="dim">${info}</div></div><button class="btn round" data-act="kill" data-run="${r.id}" aria-label="Cancel and requeue" title="Cancel and requeue">${I("x")}</button></div>
    <div class="sm dim">${esc(r.model)} · ${usage(r)}</div>
    ${when(r.output?.length, () => `<pre class="live">${esc(r.output.slice(-5).join("\n"))}</pre>`)}
    <div class="steps" data-progress="${r.number}">${all.map((n, j) => `<span class="${state(j)}"><i></i>${esc(n)}</span>`).join("")}</div></div>`;
}
const EMPTY = {
  prs: ["No open PRs", ""], issues: ["No open issues", ""],
  tasks: ["No tasks yet", '<p class="dim">Describe what you want to build. One agent implements it, others review it, then Archangel Protocol opens a PR.</p>'],
};
function nothing(f) {
  if (f.scanned) return empty("check", ...EMPTY[f.flow.source]);
  return f.error ? empty("refresh", "GitHub unavailable", `<p class="dim">${esc(f.error)}</p>`) : empty("refresh", "Loading", '<p class="dim">Large repositories may take a moment.</p>');
}
const doneRow = (m) => `<a href="${esc(m.url)}" target="_blank" rel="noreferrer"><span class="dim num nr">#${m.number}</span><span class="grow hi cut">${esc(m.title)}</span><span class="dim sm">${ago(m.ts)}</span></a>`;
/** PRs end in a merge; other sources produce a PR. */
const WORDS = { true: { wait: "Waiting on others", done: "Merged", last: "Recently merged", first: [], end: "Merge" }, false: { wait: "Waiting", done: "PR opened", last: "Recently opened", first: ["Build"], end: "Open PR" } };
const section = (title, html) => when(html, () => `<h2>${title}</h2>${html}`);
const card = (html) => when(html, () => `<div class="card list">${html}</div>`);
function groupBy(items, field) {
  const groups = new Map();
  for (const p of items) {
    if (!groups.has(p[field])) groups.set(p[field], []);
    groups.get(p[field]).push(p);
  }
  return groups;
}
function pipe(f) {
  const w = WORDS[f.flow.source === "prs"], by = groupBy(f.items, "stage"), of = (s) => by.get(s) ?? [], mine = mineOf(f);
  const phases = [...w.first, ...f.flow.steps.map((s) => s.name), w.end], wait = [...groupBy(of("wait"), "reason")].sort((a, b) => b[1].length - a[1].length);
  const c = (n, l) => `<div><b class="num">${n}</b><span class="sm">${l}</span></div>`;
  return banner(f.status.level, esc(f.status.text)) + when(f.baseRed, () => banner("warn", "Default branch CI failed. Auto-merge is paused."))
    + when(f.flow.source === "tasks", () => `<button class="btn go" style="justify-self:start" data-act="task">${I("plus")}New task</button>`)
    + `<div class="card funnel">${c(of("wait").length + of("ci").length, w.wait)}${c(of("queue").length, "Queued")}${c(f.running.length, "In progress")}${c(mine.length, "For you")}${c(f.stats.doneTotal, w.done)}</div>`
    + section("Running now", each(f.running, (r) => runningCard(f, r, phases)))
    + section("For you", card(each(mine, (p) => itemRow(p, `<span class="tag ${LV[p.stage]}">${LN[p.stage]}</span>`))))
    + when(!f.items.length, () => nothing(f))
    + section("Other items", fold("queue", "Queued", of("queue")) + fold("ci", "CI running", of("ci")) + each(wait, ([k, v]) => fold("w:" + k, k, v)))
    + section(w.last, card(each(f.done.slice(0, 10), doneRow)));
}
const logRow = (e) => `<div class="ev" style="font-size:15px">${dot(e.level)}<div class="row sp"><span>${when(e.number, () => `<button class="hi" data-item="${e.number}">#${e.number}</button> `)}${esc(e.text)}</span><span class="dim sm num" style="white-space:nowrap">${new Date(e.ts).toLocaleString("en-US", { dateStyle: "short", timeStyle: "short" })}</span></div></div>`;
const efficiency = (f) => section("Token Efficiency · Last 24 hours", each(f.efficiency ?? [], (r) =>
  `<div class="card pad"><div class="row sp"><b class="hi">${esc(PASS[r.pass] ?? r.pass)} · ${esc(r.model)}</b><span>${nf(r.tokens)} weighted tokens</span></div>
  <div class="sm">${de(r.runs)} runs · ${nf(r.discarded)} tokens on failed or discarded runs · ${de(r.saved)} diff bytes omitted (~${nf(Math.round(r.saved / 4))} input tokens at 4 bytes/token) · ${nf(r.cached)} cached input tokens reported</div></div>`));
const log = (f) => efficiency(f) + section("Recent agent runs", each(f.recent ?? [], (r) => `<div class="card pad"><div class="row sp"><b class="hi">#${r.number} · ${esc(PASS[r.pass] ?? r.pass)} · ${esc(r.model)}</b><span>${dur(r.ended - r.started)}</span></div><div class="sm">${esc({ done: "Done", failed: "Error", void: "Discarded" }[r.status])} · ${usage(r)}</div></div>`)) + `<h2>Events</h2><div class="card pad">${each(S.events.filter((e) => e.flow === f.flow.id), logRow) || empty("clock", "No events yet")}</div>`;
