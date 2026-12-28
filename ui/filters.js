"use strict";
const filters = {
  repositories: ["Additional repositories", "repositories", "Select repositories or enter owner/repo. All share rules, limits and start/stop controls. Each repository uses its own rule files. Stop before changing this selection."],
  requiredChecks: ["Required checks (empty = all)", "checks", "Checks seen on open PRs and the default branch. Missing required checks and any failed check block progress."],
  onlyLabels: ["Require any of these labels (empty = all)", "labels", "Repository labels"],
  blockLabels: ["Exclude these labels", "labels", "Repository labels"],
  onlyAuthors: ["Only these authors (empty = all)", "authors", "Authors of open items"],
  bots: ["Review bots", "bots", "Bots seen in reviews and comments on open PRs. You can add a GitHub username. Only selected GitHub bots can replace review steps."],
};
const filterPath = (k) => k === "repositories" ? k : k === "bots" ? "review.bots" : "conditions." + k;
const filterQuery = (k, raw) => k === "bots" ? raw.toLowerCase().replace(/^@/, "").replace(/\[bot\]$/, "") : raw;
const canAddFilter = (k, q, list) => q && !list.includes(q) && (k !== "repositories" || q.includes("/"));
function picker(k) {
  const selected = get(filterPath(k));
  return `<div class="filter"><span>${filters[k][0]}</span><button type="button" class="choose" data-choose="${k}" aria-label="Choose: ${filters[k][0]}"><span class="grow">${each(selected, (x) => `<span class="tag">${esc(x)}</span>`) || "Choose …"}</span><span class="sm" id="count-${k}"></span>${I("chev")}</button></div>`;
}
let selection;
function choose(k) {
  const [title, key, hint] = filters[k];
  selection = new Set(get(filterPath(k)));
  $("dlg").innerHTML = `<div class="head"><h2 class="grow">${title}</h2><button class="btn round" data-close aria-label="Close">${I("x")}</button></div><div class="body">
    <p>${hint}</p><input id="query" type="search" aria-label="Search or add" placeholder="Search or enter a custom value …" autofocus>
    <div id="results" class="choices"></div><div class="row"><button class="btn" data-clearfilter>Clear selection</button><span class="grow"></span><button class="btn go" data-applyfilter="${k}">Apply</button></div></div>`;
  const search = $("query"), results = $("results");
  let repositories = [];
  if (k === "repositories") {
    const root = targets(cur()).find((x) => x.flow.id === rootId(cur())).flow;
    api("repositories", { id: root.id }).then((names) => {
      if (!results.isConnected) return;
      repositories = names.filter((name) => name !== root.repo);
      draw();
    }).catch((e) => toast(e.message));
  }
  function draw() {
    const q = filterQuery(k, search.value.trim());
    const names = k === "repositories" ? repositories : cur().choices?.[key] ?? [];
    const list = [...new Set([...selection, ...names])].filter((v) => v.toLowerCase().includes(q.toLowerCase()));
    const custom = canAddFilter(k, q, list);
    if (custom) list.unshift(q);
    put(results, each(list, (v) => `<label><input type="checkbox" value="${esc(v)}" ${selection.has(v) ? "checked" : ""}>${esc(v)}${custom && v === q ? " add" : ""}</label>`) || `<p class="dim">${cur().scanned ? "No matches. You can enter a custom value." : "Loading repository …"}</p>`);
  }
  search.oninput = draw;
  results.onchange = ({ target: t }) => { selection[t.checked ? "add" : "delete"](t.value); results._h = null; };
  $("dlg").querySelector("[data-clearfilter]").onclick = () => { selection.clear(); draw(); };
  let names = JSON.stringify(cur().choices?.[key]);
  results.refresh = () => { const latest = JSON.stringify(cur().choices?.[key]); if (names !== latest) { names = latest; draw(); } };
  draw();
  $("dlg").showModal();
}
const labels = () => picker("onlyLabels") + picker("blockLabels") + picker("onlyAuthors");

function sourceFields() {
  const { source, repo } = draft;
  const branch = source === "prs"
    ? select("mergeMethod", "Merge method", [["squash", "squash"], ["merge", "merge"], ["rebase", "rebase"]])
    : inp("base", "Target branch") + inp("pushRepo", "Push branches to");
  return sec(source, "Source", box(`<div class="grid2">${inp("name", "Name")}
    <label class="f">Source<input value="${NOUN[source][1]} from ${esc(repo)}" disabled></label>${branch}</div>${picker("repositories")}`));
}

function sourceFilters() {
  if (draft.source === "tasks") return "";
  if (draft.source === "issues") return sec("filter", "Only issues that …", box(
    sw("conditions.pick", "I select manually", "When off, agents work on all matching issues automatically. This can use many tokens.")
    + sw("conditions.skipAssigned", "Are unassigned", "Avoid duplicating someone else’s work")
    + `<div class="grid2">${labels()}</div>`));
  return sec("filter", "Only PRs that …", box(
    sw("conditions.skipDrafts", "Are ready for review", "Skip draft PRs")
    + sw("conditions.ci", "Have passing CI", "Skip reviews while CI is running or failing")
    + `<div class="grid2">${picker("requiredChecks")}${inp("conditions.maxLines", "Maximum lines (0 = unlimited)", "number")}${labels()}</div>`));
}

function botFields() {
  const bots = draft.review.bots;
  if (!bots.length) return box(picker("bots")
    + '<p class="sm">No bot selected. Archangel Protocol uses your review steps. Auto-merges that require bot approval will need your confirmation.</p>');
  const label = bots.length === 1 ? `Approval by ${esc(bots[0])} is enough` : "Approval from any selected bot is enough";
  return box(picker("bots")
    + sw("review.useBot", label, "Approval on this exact commit replaces the review steps. Unresolved objections still take priority.")
    + sw("review.judgeBot", "Evaluate open bot findings", "Classify each as fixed, false positive, or valid. Only valid findings block progress. When off, all open findings block progress."));
}

function filterCounts(f = cur()) {
  for (const [k, [, key]] of Object.entries(filters)) if (k !== "repositories") put($("count-" + k), `${f.choices?.[key]?.length ?? 0} found`);
  $("results")?.refresh?.();
}
