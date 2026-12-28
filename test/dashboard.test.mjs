import { test } from "node:test";
import assert from "node:assert/strict";
import { renderer } from "./ui.mjs";

const { model, tab, ticketRoute } = renderer("({ model: dashboardModel, tab, ticketRoute })");
const workflow = (source = "prs") => ({ source, steps: [{ name: "Review" }, { name: "Documentation" }], review: { bots: [] } });

test("Dashboard opens first and PRs follow valid routes", () => {
  assert.equal(tab, "dashboard");
  const { links } = model({ flow: workflow(), items: [], running: [], done: [] });
  assert.deepEqual([...ticketRoute(links, "step1", "fix")], ["step1-findings", "findings-fix"]);
  assert.deepEqual([...ticketRoute(links, "patch", "queue")], ["patch-ci", "ci-queue"]);
  assert.deepEqual([...ticketRoute(links, "step1", "human")], []);
});

test("PR moves through review and fixes to merge", () => {
  const flow = workflow();
  const place = (stage, nextReview, pass) => model({
    flow, items: [{ number: 7, stage, nextReview }], running: pass ? [{ number: 7, pass }] : [], done: [],
  }).placed.get(7);
  assert.equal(place("queue", "Review"), "queue");
  assert.equal(place("review", undefined, "Review"), "step0");
  assert.equal(place("queue", "Documentation"), "step1");
  assert.equal(place("review", undefined, "Documentation"), "step1");
  assert.equal(place("build", undefined, "Fix"), "fix");
  assert.equal(place("ready"), "ready");
  flow.steps = [];
  assert.equal(place("ready"), "ready");
});

test("Completed tasks appear once and merged PRs remain visible", () => {
  const flow = workflow("tasks");
  const done = [{ number: 7, url: "https://github.com/o/r/pull/42" }];
  const view = model({ flow, items: [{ number: 7, stage: "done" }, { number: 8, stage: "build" }], running: [], done });
  assert.equal(view.nodes.get("done").items.length, 1);
  assert.equal(view.placed.get(8), "build");
  const prs = model({ flow: workflow(), items: [], running: [], done });
  assert.equal(prs.nodes.get("done").items[0].url, done[0].url);
});

test("Changing bot approval redraws the route even if all stations are unchanged", () => {
  const flow = workflow();
  const f = { flow, items: [], running: [], done: [] };
  const initial = model(f);
  flow.review = { useBot: true, bots: ["coderabbitai"] };
  const next = model(f);
  const changed = renderer("routesChanged");
  assert.equal(changed(initial, next), true);
  assert.equal(changed(next, model(f)), false);
  assert.equal(changed(next, initial), true);
});
