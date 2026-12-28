"use strict";
const sw = (p, l, s) => `<label class="sw"><span>${l}<small>${s}</small></span><input type="checkbox" role="switch" data-f="${p}" ${get(p) ? "checked" : ""}></label>`;
const inp = (p, l, type = "text") => `<label class="f">${l}<input type="${type}" data-f="${p}" value="${esc(get(p))}"></label>`;
const lst = (p, l, ph = "") => `<label class="f">${l}<input data-f="${p}" data-k="list" value="${esc(get(p).join(", "))}" placeholder="${ph}"></label>`;
const area = (p, l) => `<label class="f">${l}<textarea data-f="${p}">${esc(get(p))}</textarea></label>`;
const options = (now, all) => each(all, ([v, l]) => `<option value="${esc(v)}" ${now === v ? "selected" : ""}>${esc(l)}</option>`);
const select = (p, l, all) => `<label class="f">${l}<select data-f="${p}">${options(get(p), all)}</select></label>`;
const seg = (p, all) => `<div class="seg">${each(all, ([v, l]) => `<button type="button" data-seg="${p}" data-v="${v}" aria-pressed="${get(p) === v}">${l}</button>`)}</div>`;
const sec = (i, title, body) => `<div class="flow"><div class="rail"><b>${I(i)}</b></div><div><h2>${title}</h2>${body}</div></div>`;
const rule = (a, b) => `<div class="rule"><span class="hi">${a}</span>${I("arrow")}<div>${b}</div></div>`;
const box = (html) => `<div class="card pad wrap">${html}</div>`;
const sameFamily = () => when(cur()?.sameFamily, () => banner("warn", "The author and all reviewers use the same model family. A different family may catch more mistakes."));
const engines = { opencode: "OpenCode", claude: "Claude · Subscription", "claude-api": "Claude · API", codex: "ChatGPT · Subscription", "codex-api": "OpenAI · API" };
function inventory(engine) {
  if (engine === "opencode") return S.models;
  if (engine === "codex") return S.codex ?? [];
  if (engine === "codex-api") return S.codexApi ?? S.codex ?? [];
  const ids = engine === "claude-api" && S.claudeApi?.length ? S.claudeApi : S.claude;
  const known = S.models.filter((m) => m.startsWith("anthropic/claude-")).map((m) => m.slice(10));
  return [...(ids ?? []), ...known, "opus", "sonnet", "haiku"];
}
function modelOptions(step, key) {
  const current = step[key] || "", fallback = key === "fallback", ids = new Set(inventory(step.engine));
  if (fallback) ids.delete(step.model);
  const items = [...ids].map((id) => [id, id]);
  if (current && !ids.has(current)) items.unshift([current, `${current} · Previous selection`]);
  if (fallback) items.unshift(["", "No fallback"]);
  else if (!current) items.unshift(["", ids.size ? "Choose a model" : "No models found · Refresh"]);
  return options(current, items);
}
// Refresh only the selectors when catalogs arrive after opening.
function refreshModels() {
  for (const el of $("cfg").querySelectorAll("[data-model]")) {
    const step = get(el.dataset.model), key = el.dataset.f.split(".").at(-1);
    put(el, modelOptions(step, key));
  }
}
function agentFields(p, name = "") {
  const model = (key, label) => `<label class="f">${label}<select data-model="${p}" data-f="${p}.${key}"></select></label>`;
  return `<div class="${name ? "grid3" : "grid2"}">${name}${select(p + ".engine", "Agent", Object.entries(engines))}${model("model", "Model")}</div>${area(p + ".focus", "What should the agent focus on?")}
    <div class="grid3">${model("fallback", "Fallback model (optional)")}${price(p + ".rate", "USD per million tokens")}${price(p + ".fallbackRate", "Fallback: USD per million")}</div>`;
}
const agent = (p, title) => box(`<div><span class="tag ok">${title}</span></div>${agentFields(p)}`);
const price = (p, label) => `<label class="f">${label}<input type="number" step="any" min="0" max="1000000" placeholder="Optional" data-f="${p}" value="${esc(get(p))}"></label>`;
const stepSummary = (s, i) => `<span class="step-number num">${+i + 1}</span><strong class="grow cut">${esc(s.name.trim() || "Missing name")}</strong>
  <span class="tag">${engines[s.engine]}</span><span class="step-model sm dim cut" title="${esc(s.model)}">${esc(s.model.trim() || "Missing model")}</span><span class="chev">${I("chev")}</span>`;
const stepCard = (s, i) => `<details class="card review-step" data-step="${i}">
  <summary>${stepSummary(s, i)}</summary>
  <div class="pad">${agentFields(`steps.${i}`, inp(`steps.${i}.name`, "Name"))}
    <button type="button" class="btn ghost sm" data-delstep="${i}">${I("trash")}Remove step</button>
  </div></details>`;
const steps = () => draft.steps.map(stepCard).join("") + when(draft.steps.length < 6, () => `<div><button type="button" class="btn" data-addstep>${I("plus")}Add step</button></div>`);
function addStep() {
  const i = draft.steps.length;
  let n = i + 1;
  while (draft.steps.some((s) => s.name === `Step ${n}`)) n++;
  change(() => draft.steps.push({ engine: "opencode", model: "openai/gpt-6.2-sol#medium", ...draft.steps.at(-1), name: `Step ${n}`, focus: "" }));
  const card = $("cfg").querySelector(`[data-step="${i}"]`);
  card.open = true;
  card.querySelector("input").select();
  card.scrollIntoView({ block: "nearest" });
}

function reviewRules() {
  return box(`<p class="dim sm">Each agent receives every rule on every run. Reviewers must address each rule for the run to count.</p>
    <label class="f">One rule per line<textarea data-f="rules" data-k="lines" rows="6">${esc(draft.rules.join("\n"))}</textarea></label>
    <div class="grid2">${lst("ruleFiles", "Repository rule files", "AGENTS.md")}${inp("language", "Language on GitHub")}</div>`);
}

function prActions() {
  const fix = [["wait", "Waiting"], ["fix", "Fix with agent"]];
  const merge = seg("then.merge", [["click", "Merge on click"], ["auto", "Merge automatically"]])
    + when(draft.then.merge === "auto", () => sw("then.autoNeedsBot", "Require bot approval for auto-merge", "PRs reviewed only by your agents still need your confirmation"));
  const push = seg("then.push", [["click", "Push on click"], ["auto", "Push automatically"]])
    + '<div class="dim sm" style="margin-top:8px">The commit goes directly to the PR branch, including branches owned by others.</div>';
  return rule("All checks passed", merge)
    + rule("Findings", seg("then.findings", [["click", "Post on click"], ["auto", "Post automatically"], ["fix", "Fix with agent"]]))
    + rule("CI failed", seg("then.ci", fix))
    + rule("Merge conflict", seg("then.conflict", fix))
    + rule("Fix ready", push);
}

function buildActions() {
  const open = seg("then.open", [["click", "Open PR on click"], ["auto", "Open PR automatically"]])
    + sw("then.draft", "Open as draft", "Mark it ready for review on GitHub");
  return rule("All checks passed", open) + rule("Findings", '<span class="tag ok">Fix automatically</span>');
}

function actionFields(pr) {
  const sensitive = `<input aria-label="Sensitive paths" data-f="then.sensitivePaths" data-k="list" value="${esc(draft.then.sensitivePaths.join(", "))}">
    <div class="dim sm" style="margin-top:6px">Always requires confirmation, even in automatic mode.</div>`;
  return `<div class="card">${pr ? prActions() : buildActions()}${rule("Sensitive path", sensitive)}
    ${rule("Failed twice", '<span class="tag error">Ask me</span>')}</div>`;
}

function tokenFields(pr) {
  const { profile, compact } = draft.economy;
  const detail = compact ? "Short replies and one context line per hunk. Agents can read surrounding code and callers." : "Full diffs for every review.";
  const economy = profile === "economy";
  const fallback = economy ? " First reviews of up to 50 changed lines prefer the cheaper fallback when both rates are set. Sensitive changes and open threads are excluded." : "";
  const delay = when(pr, () => inp("economy.quietMin", "Delay before review (0–120 min)", "number"));
  return box(seg("economy.profile", [["quality", "Maximum Quality"], ["balanced", "Balanced"], ["economy", "Economy"]])
    + `<p class="sm">${detail}${fallback}</p>`
    + when(compact, () => sw("economy.delta", "Allow delta reviews after a fix", "Enable only if project rules permit. The first reviewer can check the fix against its previous full approval. Other steps still review the whole change."))
    + inp("economy.perRun", `Weighted tokens per run (0 = ${economy ? "150,000" : "unlimited"})`, "number")
    + `<p class="sm">Stops at the next usage report and asks you to review the limit. Some providers only report at completion.</p>
      <div class="grid3">${delay}${inp("limits.dailyTokens", "Tokens per day (0 = unlimited)", "number")}${price("limits.dailyUsd", "USD per day (0 = unlimited)")}</div>
      <p class="sm">The delay allows time for more commits and bot reviews. Costs come from the CLI or your rates per million weighted tokens. Daily limits prevent new starts. Active agents may exceed the limit.</p>`);
}

function limitFields(pr) {
  const limit = (field, label) => inp("limits." + field, label, "number");
  return `<div class="card pad grid3">
    ${limit("slots", "Concurrent agents")}${limit("maxDiffKb", "Maximum diff in KB (0 = unlimited)")}
    ${limit("idleMin", "Inactivity timeout (min)")}${limit("hardMin", "Time limit per step (min)")}
    ${inp("then.rounds", "Fix rounds before asking me", "number")}
    ${when(pr, () => limit("mergesPerHour", "Auto-merges per hour (0 = unlimited)"))}</div>
    <div><button type="button" class="btn ghost" data-act="remove" data-id="${esc(draft.id)}">${I("trash")}Delete workflow</button></div>`;
}
