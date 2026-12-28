"use strict";
// Render views from the latest state. Forms and item details live separately.

const $ = (id) => document.getElementById(id);

// List positions change between ticks. Start can even be replaced by Stop.
function focusKey(control) {
  if (control.localName === "summary") return control.parentElement.dataset.key;
  if (control.href) return control.href;
  if (Object.keys(control.dataset).length) return JSON.stringify(control.dataset);
}
function put(el, html) {
  if (!el || el._h === html) return;
  const active = document.activeElement;
  const key = active && el.contains(active) && focusKey(active);
  el.innerHTML = html;
  if (el.id === "main" || el.id === "stations") syncProgress(el);
  el._h = html;
  if (key) [...el.querySelectorAll(active.localName)].find((c) => focusKey(c) === key)?.focus({ preventScroll: true });
}
// Keep each progress bar on the same timeline across live updates and tab switches.
function syncProgress(el) {
  for (const bar of el.querySelectorAll(".steps .now i, .ticket.working")) {
    const number = bar.dataset.ticket ?? bar.closest(".steps").dataset.progress;
    for (const animation of bar.getAnimations({ subtree: true })) {
      if (animation.animationName === "run") animation.startTime = -(Number(number) * 317 % 2800);
    }
  }
}
let toastT;
function toast(m) {
  const el = $("toast");
  if (!el.showPopover) ($("dlg").open ? $("dlg") : document.body).append(el);
  el.textContent = m; el.showPopover?.(); clearTimeout(toastT);
  toastT = setTimeout(() => { el.hidePopover?.(); el.textContent = ""; }, 7000);
}

function render() {
  if (page !== "set" && !cur()) page = null;
  const f = cur();
  put($("top"), header(f));
  put($("nav"), navBar());
  if (!f) return put($("main"), landing());
  if (tab === "cfg") return editor(f);
  if (tab === "dashboard") return dashboard(f);
  put($("main"), `<div class="wrap">${head(f)}${tab === "log" ? log(f) : pipe(f)}</div>`);
}
const landing = () => page === "set" || S.offline ? settings() : home();

function header(f) {
  const crumb = f ? ico(f.flow) + `<span class="cut">${esc(f.flow.name)}</span>` : page === "set" ? I("gear") + "Settings" : I("home") + "Overview";
  return `<div class="logo"><img width="28" height="28" alt="" src="icon.png">Archangel Protocol</div><div class="crumb">${crumb}</div><div class="pill">${pulse()}</div>`;
}
function pulse() {
  if (S.offline) return dot("error") + "Host disconnected";
  if (failed || (S.beat && S.now - S.beat > 180000)) return dot("error") + "Scheduler stalled";
  const run = S.flows.reduce((n, x) => n + x.running.length, 0);
  const role = S.personalLogin ? `@${esc(S.personalLogin)} · Manual · ` : { host: "Host · ", remote: "Remote · ", local: "" }[S.account.role];
  return (run ? dot("ok") : dot("")) + role + (run ? count(run, "agent running", "agents running") : "No active agents");
}
function navBar() {
  const nav = (id, label, inner, cls = "") => `<button data-go="${id}" class="${cls}" aria-label="${esc(label)}" title="${esc(label)}" ${(cur() ? rootId(cur()) : page ?? "") === id ? 'aria-current="page"' : ""}>${inner}</button>`;
  return nav("", "Overview", I("home")) + "<hr>" + each(workflows(), (x) => nav(x.flow.id, x.flow.name, ico(x.flow)))
    + `<button data-act="new" aria-label="New workflow" title="New workflow">${I("plus")}</button>` + nav("set", "Settings", I("gear"), "end");
}

function toggle(f, xl = "") {
  const id = f.flow.id, draining = targets(f).some((x) => x.draining);
  if (!f.flow.on && !draining) return `<button class="btn go ${xl}" data-act="start" data-id="${id}">${I("play")}Start</button>`;
  return `<button class="btn ${xl}" data-act="drain" data-id="${id}" title="Finish running steps and then stop" ${draining ? "disabled" : ""}>${I("clock")}${draining ? "Finishing …" : "Drain"}</button>
    <button class="btn stop ${xl}" data-act="stop" data-id="${id}">${I("stop")}Stop</button>`;
}
const NEW = `<button class="btn go" data-act="new">${I("plus")}New workflow</button>`;
function resume(f) {
  const repos = targets(f), mine = repos.reduce((n, x) => n + mineOf(x).length, 0);
  const status = repos.find((x) => x.status.level === "warn") ?? repos.find((x) => x.running.length) ?? f;
  return `<div class="card pad row">${ico(f.flow, "m")}<div class="grow"><button class="hi cut b" style="font-size:16px" data-go="${status.flow.id}">${esc(f.flow.name)}</button><div class="dim sm cut">${f.flow.group ? esc(status.flow.repo) + " · " : ""}${esc(status.status.text)}</div></div>${when(mine, () => `<span class="tag ok">${mine} for you</span>`)}${toggle(f)}</div>`;
}
const tile = (f) => `<button class="card" data-go="${f.flow.id}">${ico(f.flow, "l")}<div class="grow"><h3 class="cut">${esc(f.flow.name)}</h3><div class="dim sm cut">${esc(targets(f).map((x) => x.flow.repo).join(", "))}</div><div class="dim sm">${targets(f).reduce((n,x) => n + x.items.length, 0)} open</div></div></button>`;
function home() {
  if (!S.flows.length) return `<div class="wrap">${empty("box", "No workflows yet", `<p class="dim">A workflow handles PRs, issues, or your own tasks according to your rules.</p>${NEW}`)}</div>`;
  return `<div class="wrap"><h1>Resume</h1>${each(workflows(), resume)}<div class="row sp" style="margin-top:14px"><h1>Workflows</h1>${NEW}</div><div class="lib">${each(workflows(), tile)}</div></div>`;
}

function head(f) {
  const t = (k, i, n) => `<button role="tab" aria-selected="${tab === k}" data-tab="${k}">${I(i)}${n}</button>`;
  return `<div class="row wrapf">${ico(f.flow, "l")}<div class="grow"><h1 class="cut">${esc(f.flow.name)}</h1><div class="meta"><span>${I("box")}${esc(f.flow.repo)}</span><span>${I(f.flow.source)}${f.items.length} open</span><span>${I("clock")}${f.scanned ? "Updated " + ago(f.scanned) : "Loading"}</span></div></div>
    ${toggle(f, "xl")}<button class="btn round xl" data-act="scan" data-id="${f.flow.id}" aria-label="Refresh" title="Refresh">${I("refresh")}</button></div>
    ${when(f.flow.group, () => `<div class="seg" aria-label="Repositories">${each(targets(f), (x) => `<button data-target="${x.flow.id}" aria-pressed="${x.flow.id === page}">${esc(x.flow.repo)} · ${x.items.length}${x.running.length ? ` · ${x.running.length} active` : ""}${x.error ? " ⚠" : ""}</button>`)}</div>`)}
    <div class="tabs" role="tablist">${t("dashboard", "pulse", "Dashboard")}${t("cfg", "flow", "Workflow")}${t("pipe", "list", "Pipeline")}${t("log", "clock", "History")}</div>
    ${when(S.personalLogin && tab === "cfg", () => banner("warn", "You’re editing the saved rules. Automatic GitHub writes are paused for this personal session."))}`;
}

// ---- Pipeline ----
