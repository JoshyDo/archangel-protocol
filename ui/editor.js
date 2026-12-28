"use strict";
// Live refreshes must leave the unsaved draft and expanded steps intact.
let draft = null, dirty = false;
const get = (path) => path.split(".").reduce((o, key) => o[key], draft);

function set(path, value) {
  if (path === "then.merge" && value === "auto" && cur().flow.on && cur().flow.then.merge !== "auto") {
    throw new Error("Stop this workflow before switching to auto-merge.");
  }
  const keys = path.split("."), field = keys.pop();
  keys.reduce((o, key) => o[key], draft)[field] = value;
  dirty = true;
  saveBar();
}

function change(edit) {
  // Removing a step changes indices but preserves step identity.
  const step = (el) => draft.steps[el.dataset.step];
  const expanded = new Set(Array.from($("cfg").querySelectorAll("[data-step][open]"), step));
  edit();
  dirty = true;
  form();
  for (const el of $("cfg").querySelectorAll("[data-step]")) el.open = expanded.has(step(el));
}

function preset(key) {
  set("then.merge", key === "merge" ? "auto" : "click");
  const fix = key === "fix" ? "fix" : "wait";
  Object.assign(draft.then, {
    findings: key === "fix" ? "fix" : "click",
    ci: fix, conflict: fix, push: "click", autoNeedsBot: true,
  });
  draft.conditions.ci = true;
}

function presetCards() {
  const card = (key, icon, title, hint) => `<button type="button" class="card pickcard" data-preset="${key}">
    <span class="row hi b">${I(icon)}${title}</span><span class="sm">${hint}</span></button>`;
  return `<div class="grid3 presets">
    ${card("review", "eye", "Review", "Confirm each decision")}
    ${card("fix", "wrench", "Fix", "Prepare fixes, push on click")}
    ${card("merge", "prs", "Auto-Merge", "Only with bot approval and passing CI")}
    </div><p class="sm">Presets change actions and enable CI checks. Save to apply.</p>`;
}

function form() {
  const pr = draft.source === "prs";
  const commits = sw("commit.signoff", "Add Signed-off-by", "You certify the Developer Certificate of Origin in your own name.")
    + when(!pr, () => area("commit.note", "Append to every PR description"));
  $("cfg").innerHTML = when(pr, presetCards) + sourceFields() + sourceFilters()
    + when(!pr, () => sec("wrench", "Build", agent("writer", "Builds and revises") + sameFamily()))
    + sec("eye", "Review", when(pr, botFields) + steps())
    + sec("book", "Rules", reviewRules())
    + sec("flow", "If … then …", actionFields(pr))
    + when(pr, () => sec("wrench", "Fix with agent", agent("writer", "Fix agent") + sameFamily()))
    + sec("send", "Commits", box(commits))
    + sec("gauge", "Token Efficiency", tokenFields(pr))
    + sec("clock", "Limits", limitFields(pr))
    + '<div id="save"></div>';
  saveBar();
  refreshModels();
  filterCounts();
}

function saveBar() {
  put($("save"), when(dirty, () => `<div class="save"><span class="grow hi">Unsaved changes</span>
    <button type="button" class="btn" data-revert>Discard</button><button class="btn go">${I("check")}Save</button></div>`));
}

function editor(f) {
  if (!draft) {
    draft = structuredClone(f.flow);
    draft.repositories = targets(f).filter((x) => x.flow.id !== rootId(f)).map((x) => x.flow.repo);
    $("main")._h = null;
    put($("main"), '<div class="wrap"><div id="fh"></div><form id="cfg" class="wrap" style="width:100%"></form></div>');
    form();
  } else {
    refreshModels();
    filterCounts(f);
  }
  put($("fh"), `<div class="wrap">${head(f)}</div>`);
}

const forget = () => { draft = null; dirty = false; };
async function leave() {
  if ($("cfg")?.inert) return false;
  if (dirty && !await ask("Discard unsaved changes?")) return false;
  detailRequest++;
  forget();
  return true;
}
