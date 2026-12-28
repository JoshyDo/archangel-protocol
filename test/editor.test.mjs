import { test } from "node:test";
import assert from "node:assert/strict";
import { renderer } from "./ui.mjs";

function openEditor(source = "prs", on = false) {
  const flow = {
    id: "one", repo: "owner/repo", name: "Test", source, on, steps: [], writer: {}, rules: [], ruleFiles: [],
    conditions: { requiredChecks: [], onlyLabels: [], blockLabels: [], onlyAuthors: [], ci: false },
    review: { bots: ["robot"] }, then: { merge: "click", push: "auto", sensitivePaths: [".github/"] },
    commit: {}, economy: { profile: "quality" }, limits: {},
  };
  const elements = {};
  const document = { getElementById: (id) => elements[id] ??= { id, querySelectorAll: () => [] } };
  const app = renderer(`
    page = flow.id;
    S = { flows: [{ flow, items: [], running: [] }] };
    editor(cur());
    ({ click: CLICK, get, set, refresh: () => editor(cur()), dirty: () => dirty })`,
    { document, flow });
  return { ...app, flow, html: () => elements.cfg.innerHTML };
}

test("Enabling auto-merge requires a stopped workflow through either control", () => {
  const e = openEditor("prs", true);
  assert.throws(() => e.click.preset({ preset: "merge" }), /Stop this workflow/);
  assert.throws(() => e.click.seg({ seg: "then.merge", v: "auto" }), /Stop this workflow/);
  assert.equal(e.dirty(), false);
  assert.equal(e.get("then.merge"), "click");
  assert.equal(e.get("conditions.ci"), false);
});

test("Presets change only the draft; live refresh keeps edits and confirmation defaults", () => {
  const e = openEditor();
  e.set("name", "Edited");
  e.click.preset({ preset: "merge" });
  e.refresh();
  assert.equal(e.get("name"), "Edited");
  assert.equal(e.flow.name, "Test");
  assert.equal(e.flow.then.merge, "click");
  assert.equal(e.get("then.merge"), "auto");
  assert.equal(e.get("then.autoNeedsBot"), true);
  assert.equal(e.get("conditions.ci"), true);
  assert.match(e.html(), /data-f="then.autoNeedsBot"/);
  e.click.preset({ preset: "fix" });
  assert.equal(e.get("then.merge"), "click");
  assert.equal(e.get("then.push"), "click");
  assert.equal(e.get("then.ci"), "fix");
  e.click.preset({ preset: "review" });
  assert.equal(e.get("then.ci"), "wait");
  assert.equal(e.get("then.findings"), "click");
  assert.deepEqual(e.get("then.sensitivePaths"), [".github/"]);
});

test("Issue and task workflows build PRs and only issues have assignment filters", () => {
  for (const source of ["issues", "tasks"]) {
    const html = openEditor(source).html();
    assert.match(html, /data-seg="then.open"/);
    assert.match(html, /data-f="commit.note"/);
    assert.doesNotMatch(html, /data-preset=|data-seg="then.merge"|data-choose="bots"/);
    assert.equal(html.includes('data-f="conditions.pick"'), source === "issues");
  }
});
