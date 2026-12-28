"use strict";
// Current workflow and the connection to the desktop host.
let S = null, page = null, tab = "dashboard", failed = "", pressed = false;
const unfolded = new Set();
const rootId = (f) => f.flow.group ?? f.flow.id;
const targets = (f) => S.flows.filter((x) => rootId(x) === rootId(f));
const workflows = () => S.flows.filter((x) => rootId(x) === x.flow.id);
const cur = () => S.flows.find((f) => f.flow.id === page);

async function api(act, body = {}) {
  try { return await window.__TAURI__.core.invoke("tg", { act, body }); }
  catch (e) { throw new Error(String(e)); }
}
const ask = (message) => api("confirm", { message });
let revision = 0;
async function load() {
  const at = ++revision;
  try {
    const state = await api("state");
    if (at !== revision) return;
    S = state; failed = "";
  } catch (e) {
    if (at !== revision) return;
    failed = e.message;
    if (!S) $("main").textContent = `Unable to load workflows: ${failed}. Retrying…`;
  }
  if (S && !pressed) render(); // Keep the pressed button in place.
}

async function refresh() {
  try { if (!document.hidden || !S) await load(); }
  catch (e) { toast(`Unable to show workflows: ${e.message}. Retrying…`); }
  finally { setTimeout(refresh, 1500); }
}
