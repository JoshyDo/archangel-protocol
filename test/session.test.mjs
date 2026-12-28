import { test } from "node:test";
import assert from "node:assert/strict";
import { renderer } from "./ui.mjs";

test("Only a local, stopped host can choose a temporary GitHub identity", () => {
  const panel = renderer(`(role, on, login) => {
    S = { githubApp: "Pending", account: { role }, personalLogin: login,
      flows: [{ flow: { on }, running: [] }] };
    return githubPanel();
  }`);
  assert.match(panel("local", false), /Use personal GitHub/);
  assert.match(panel("local", true), /Stop all workflows/);
  assert.doesNotMatch(panel("host", false), /data-act=/);
  assert.equal(panel("remote", false), "");
  assert.match(panel("local", false, "demo"), /@demo.*Return to GitHub App/s);
});

test("Cancelling the account confirmation keeps the current identity", async () => {
  const calls = [];
  const invoke = async (_, { act, body }) => {
    calls.push(act);
    if (act === "personalAccount") return "demo";
    assert.match(body.message, /@demo/);
    return false;
  };
  await renderer(`S = {}; accountActions.personalSession()`, { window: { __TAURI__: { core: { invoke } } } });
  assert.deepEqual(calls, ["personalAccount", "confirm"]);
});
