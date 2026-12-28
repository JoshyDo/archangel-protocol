"use strict";
async function go(id) {
  if (!await leave()) return;
  page = id || null; tab = "dashboard";
  $("main").scrollTop = 0;
  render();
}
const mayStart = (f) => {
  if (S.personalLogin) return ask(`Start as @${S.personalLogin}? Saved rules apply immediately. This may automatically post, push, merge or open PRs under your name.`);
  if (f.flow.source !== "prs" || f.flow.then.merge !== "auto") return true;
  const n = targets(f).flatMap((x) => x.items).filter((p) => p.stage === "ready" && p.acting).length;
  const limit = f.flow.limits.mergesPerHour;
  return !n || ask(`${count(n, "PR is ready and will be", "PRs are ready and will be")} merged automatically right away (${limit ? `up to ${limit} per hour` : "no hourly limit"}). Start?`);
};
/** Actions independent of the selected item. Forward other actions to the host. */
const ACT = {
  ...accountActions,
  async new() {
    if (tab === "cfg" && cur()) {
      if (!await leave()) return;
      render();
    }
    newFlow();
  },
  task: () => newTask(), edittask: () => editTask(detail.task),
  async remove(d) {
    if (!await ask("Delete this workflow and all its results? This will leave GitHub unchanged.")) return;
    await api("remove", { id: d.id });
    if (page === d.id) { forget(); page = null; }
    await load();
  },
  async start(d) {
    if (dirty && draft?.id === d.id) throw new Error("Save or discard your changes before starting.");
    if (!await mayStart(S.flows.find((x) => x.flow.id === d.id))) return;
    await api("start", { id: d.id });
    if (page === d.id && tab !== "dashboard" && !dirty) { forget(); tab = "dashboard"; $("main").scrollTop = 0; }
    await load();
  },
};
/** Button data attributes identify the action. */
const CLICK = {
  async target(d) {
    if (!await leave()) return;
    page = d.target; unfolded.clear(); $("main").scrollTop = 0; render();
  },
  node: (d) => selectNode(d.node),
  preset: (d) => change(() => preset(d.preset)),
  choose: (d) => choose(d.choose),
  applyfilter(d) {
    if (d.applyfilter === "bots" && selection.size > 10) throw new Error("Select up to 10 review bots.");
    if (selection.size > 50 || [...selection].some((v) => v.length > 500)) throw new Error("Select up to 50 entries of 500 characters each.");
    change(() => set(filterPath(d.applyfilter), [...selection]));
    $("dlg").close();
  },
  go: (d) => go(d.go), async tab(d) { if (d.tab !== tab && await leave()) { tab = d.tab; render(); $("main").scrollTop = 0; } },
  item: (d) => showItem(+d.item), close: () => $("dlg").close(),
  source(d) { source = d.source; newFlow($("dlg").querySelector("[name=repo]").value); },
  async do(d) {
    const { flow, number, head } = detail.item;
    if (d.do === "removeTask" && !await ask("Delete task?")) return;
    await api(d.do, { flow, number, head, personalLogin: detail.personalLogin });
    $("dlg").close();
    await load();
  },
  async act(d) { if (ACT[d.act]) return ACT[d.act](d); await api(d.act, { id: d.id, run: d.run }); await load(); },
  seg: (d) => change(() => {
    set(d.seg, d.v);
    if (d.seg === "economy.profile") {
      draft.economy.compact = d.v !== "quality";
      if (d.v === "quality") draft.economy.delta = false;
    }
  }),
  addstep: addStep,
  delstep: (d) => change(() => draft.steps.splice(+d.delstep, 1)),
  revert() { forget(); render(); },
};

const SUBMIT = {
  key: (v) => api("providerKey", v), enable: (v) => api("enable", v), join: (v) => api("join", v),
  async create(v) { const r = await api("create", { source, repo: v.repo }); forget(); page = r.id; tab = "dashboard"; },
  addtask: (v) => api("addTask", { flow: page, ...v }), edittask: (v) => api("editTask", { flow: detail.item.flow, number: detail.item.number, head: detail.item.head, ...v }),
  async cfg() {
    const editing = draft;
    const removed = targets(cur()).filter((x) => x.flow.id !== rootId(cur()) && !editing.repositories.some((r) => r.toLowerCase() === x.flow.repo.toLowerCase())).map((x) => x.flow.repo);
    if (removed.length && !await ask(`Remove ${removed.join(", ")} and delete their local tasks and history? GitHub will be unchanged.`)) return;
    const result = await api("save", { id: editing.id, flow: { ...editing, removeRepositories: removed } });
    if (draft !== editing) return;
    if (removed.includes(editing.repo)) page = result.id;
    forget();
  },
};
