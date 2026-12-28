import { test } from "node:test";
import assert from "node:assert/strict";
import { renderer } from "./ui.mjs";

test("A refresh keeps keyboard focus on the same action, even after reordering", () => {
  const document = {};
  const button = (act, id) => ({ localName: "button", dataset: { act, id }, focus() { document.activeElement = this; } });
  let buttons = [button("start", "a"), button("start", "b")];
  const list = {
    contains: (el) => buttons.includes(el), querySelectorAll: () => buttons,
    set innerHTML(next) { buttons = next; document.activeElement = null; },
  };
  const put = renderer("put", { document });
  buttons[0].focus();
  put(list, [button("start", "b"), button("start", "a")]);
  assert.equal(document.activeElement, buttons[1]);
  put(list, [button("start", "b"), button("stop", "a")]);
  assert.equal(document.activeElement, null);
});

test("Slow state requests cannot overwrite newer results", async () => {
  const first = Promise.withResolvers();
  let request = 0;
  const window = { __TAURI__: { core: { invoke: () => ++request === 1 ? first.promise : 2 } } };
  const ui = renderer("render = () => {}; ({ load, state: () => S })", { window });
  const pending = ui.load();
  await ui.load();
  first.resolve(1);
  await pending;
  assert.equal(ui.state(), 2);
});

test("Live updates recover after a rendering error", async () => {
  const errors = [], timers = [];
  let calls = 0;
  const window = { __TAURI__: { core: { invoke: () => ++calls } } };
  const refresh = renderer(`
    render = () => { if (S === 1) throw Error("display failed"); };
    toast = (message) => errors.push(message);
    refresh`, { document: {}, window, errors, setTimeout: (callback) => timers.push(callback) });
  await refresh();
  assert.match(errors[0], /display failed/);
  await timers.shift()();
  assert.equal(calls, 2);
  assert.equal(errors.length, 1);
  assert.equal(timers.length, 1);
});
