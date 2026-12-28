"use strict";
// UI events and refresh loop.

document.addEventListener("click", async (e) => {
  const link = e.target.closest("a[href]");
  if (link) {
    e.preventDefault();
    return api("openLink", { url: link.href }).catch((x) => toast(x.message));
  }
  if (e.target === $("dlg") && !$("dlg").querySelector("form[inert]")) return $("dlg").close();
  const b = e.target.closest("button"), key = b && Object.keys(CLICK).find((k) => k in b.dataset);
  if (!key) return;
  b.disabled = key === "do" || key === "act"; // Prevent double clicks.
  try { await CLICK[key](b.dataset); } catch (x) { toast(x.message); } finally { b.disabled = false; }
});

const READ = { list: (t) => t.value.split(",").map((x) => x.trim()).filter(Boolean), lines: (t) => t.value.split("\n").map((x) => x.trim()).filter(Boolean) };
const valueOf = (t) => (t.type === "checkbox" ? t.checked : READ[t.dataset.k]?.(t) ?? t.value);
document.addEventListener("input", (e) => {
  const f = e.target.dataset.f;
  if (!f) return;
  set(f, valueOf(e.target));
  const card = e.target.closest("[data-step]");
  if (card && /\.(name|model)$/.test(f)) {
    const i = card.dataset.step;
    card.querySelector("summary").innerHTML = stepSummary(draft.steps[i], i);
  }
  if (e.target.dataset.model) {
    const path = e.target.dataset.model, step = get(path);
    if (step.model === step.fallback) set(`${path}.fallback`, "");
    refreshModels();
  }
  if (f.endsWith(".engine")) {
    change(() => {
      for (const key of ["model", "fallback", "rate", "fallbackRate"]) set(f.replace("engine", key), "");
    });
  }
});
document.addEventListener("change", async (e) => {
  const key = e.target.dataset.set;
  if (!key) return;
  try { await (key === "autoUpdate" ? api(key, { on: e.target.checked }) : api("setting", { key, value: valueOf(e.target) })); } catch (x) { toast(x.message); }
  $("main")._h = null;
  await load();
});

document.addEventListener("submit", async (e) => {
  e.preventDefault();
  const form = e.target, b = form.querySelector("button.go");
  if (!b || form.inert) return;
  form.inert = true;
  b.disabled = true;
  const label = b.innerHTML;
  if (["enable", "join"].includes(e.target.id)) b.textContent = "Finish signing in using your browser …";
  try {
    await SUBMIT[form.id](Object.fromEntries(new FormData(form)));
    if ($("dlg").contains(form)) $("dlg").close();
    await load();
  } catch (x) { toast(x.message); }
  finally { form.inert = false; b.disabled = false; b.innerHTML = label; }
});
$("dlg").addEventListener("cancel", (e) => {
  if ($("dlg").querySelector("form[inert]")) e.preventDefault();
});
$("dlg").addEventListener("close", () => {
  detailRequest++;
  if ($("dlg").open) return;
  if ($("dlg").contains($("toast"))) document.body.append($("toast"));
  $("dlg").replaceChildren();
});

document.addEventListener("toggle", (e) => {
  const t = e.target, { key, patch } = t.dataset;
  if (key && t.open !== unfolded.has(key)) { unfolded[t.open ? "add" : "delete"](key); render(); }
  if (patch && t.open && !t.querySelector(".patch")) showPatch(t).catch((x) => toast(x.message));
}, true);
addEventListener("pointerdown", () => { pressed = true; });
for (const up of ["pointerup", "pointercancel", "blur"]) addEventListener(up, () => { pressed = false; });

document.body.classList.toggle("mac", /Mac/.test(navigator.platform));
addEventListener("resize", () => document.body.classList.toggle("full", innerHeight === screen.height));
refresh();
document.addEventListener("visibilitychange", () => { if (!document.hidden) load().catch((e) => toast(e.message)); });
