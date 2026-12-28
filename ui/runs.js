"use strict";
// Only lines inside a hunk are additions or deletions. Keep mode and rename metadata.
function diffHtml(text) {
  let inHunk = false;
  return each(text.split("\n"), (line) => {
    const file = line.startsWith("diff --git "), hunk = line.startsWith("@@");
    if (file || hunk) inHunk = hunk;
    const change = inHunk && { "+": "add", "-": "del" }[line[0]];
    const cls = file ? "file" : hunk ? "hunk" : change || "";
    return `<span class="${cls}">${esc(line) || " "}</span>`;
  });
}

async function showPatch(el) {
  if (el.ariaBusy === "true") return;
  el.ariaBusy = "true";
  try {
    const { flow, number } = detail.item;
    const text = await api("patch", { flow, number, run: +el.dataset.patch });
    el.insertAdjacentHTML("beforeend", `<div class="patch" tabindex="0" role="region" aria-label="Git diff">${diffHtml(text)}</div>`);
  } finally { el.ariaBusy = "false"; }
}

const line = (cls, tag, text, note) => `<div class="row top" style="margin-top:10px"><span class="tag ${cls}">${tag}</span><span><span class="hi">${esc(text)}</span> <span class="dim">${esc(note)}</span></span></div>`;
const more = (n, title, html) => when(n, () => `<details class="find"><summary>${title}</summary>${html}</details>`);
const RULE = { ok: ["ok", "ok"], violated: ["error", "violated"], "n/a": ["", "N/A"] }, BOT = { fixed: ["ok", "Bot: fixed"], false: ["ok", "Bot: false positive"], valid: ["error", "Bot: valid"] };
const POINT = { fixed: ["ok", "fixed"], rejected: ["warn", "rejected"] }, PASS = { Bauen: "Build", merge: "Merge", push: "Push", open: "Open PR" };
const finding = (x) => `<div class="find"><div class="row wrapf">${x.severity === "blocker" ? '<span class="tag error">Blocker</span>' : '<span class="tag">Minor</span>'}<code>${esc(x.file)}${when(x.line, () => ":" + x.line)}</code></div><p style="margin-top:6px">${esc(x.text)}</p></div>`;
const reviewed = (v) => each(v.findings, finding) + more(v.rules.length + v.bot.length, `${v.rules.length} rules checked${when(v.bot.length, () => `, ${v.bot.length} bot findings assessed`)}`, each(v.rules, (x) => line(...RULE[x.status], x.id, x.note)) + each(v.bot, (x) => line(...BOT[x.status], "", x.note)));
const written = (r, w) => more(w.addressed.length, `${count(w.addressed.length, "item", "items")} addressed`, each(w.addressed, (x) => line(...POINT[x.status], x.id, x.note)))
  + when(w.commit, () => `<details class="find" data-patch="${r.id}"><summary>${count(w.files.length, "file", "files")} changed · View diff</summary></details>`);
function runCard(r) {
  const { verdict: v, out: w } = r, text = (v ?? w)?.summary ?? r.error ?? r.step;
  return `<div class="card"><div class="pad"><div class="row sp"><h3>${esc(PASS[r.pass] ?? r.pass)}</h3><span class="dim sm">${facts(r.model, r.model && usage(r), dur((r.ended ?? S.now) - r.started))}</span></div>
    <p class="pre" style="margin-top:6px">${when(w?.title, () => `<span class="hi b">${esc(w.title)}</span>\n`)}${esc(text)}</p></div>${when(v, () => reviewed(v))}${when(w, () => written(r, w))}</div>`;
}
