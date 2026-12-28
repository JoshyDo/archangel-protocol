"use strict";
// Item actions, workflow creation and task dialogs.
let detail = null, source = "prs";
const show = (html) => { $("dlg").innerHTML = html; if (!$("dlg").open) $("dlg").showModal(); };
const CLOSE = `<button type="button" class="btn round" data-close aria-label="Close">${I("x")}</button>`;
const doBtn = (k, icon, label, cls = "") => `<button class="btn ${cls}" data-do="${k}">${I(icon)}${label}</button>`;
/** The host determines available actions. Render their buttons here. */
function mainButtons({ d, can }, pr) {
  const b = (k, ...rest) => when(can[k], () => doBtn(k, ...rest));
  return b("merge", "prs", "Merge", "go") + b("open", "prs", "Open PR", "go") + b("push", "send", "Push fix", "go") + when(d.stage === "patch" && !d.action, () => doBtn("nofix", "x", "Discard fix"))
    + b("pick", "wrench", "Build", "go") + b("fix", "wrench", pr ? "Fix with agent" : "Try another fix") + b("post", "send", "Post findings");
}
function sideButtons({ item, d, can, runs, task }, pr) {
  const idle = !["review", "build"].includes(d.stage), skipped = d.reason === "Skipped by you";
  const edit = task && idle && d.stage !== "done", again = skipped ? "Resume" : idle && runs.length ? (pr ? "Review again" : "Start over") : "";
  return when(edit, () => `<button class="btn" data-act="edittask">${I("edit")}Edit</button>`) + when(again, () => doBtn("recheck", "refresh", again)) + when(can.skip, () => doBtn("skip", "skip", "Skip", "ghost"))
    + when(task, () => doBtn("removeTask", "trash", "Delete", "ghost")) + when(item.url, () => `<a class="btn" href="${esc(item.url)}" target="_blank" rel="noreferrer">${I("out")}View on GitHub</a>`);
}
let detailRequest = 0;
async function showItem(number) {
  const request = ++detailRequest, flow = page;
  const result = await api("detail", { flow, number });
  if (request !== detailRequest || page !== flow || $("dlg").open) return;
  detail = result;
  const { item: i, d, runs, task } = detail, pr = detail.source === "prs";
  show(`<div class="head"><div class="grow"><h3>#${i.number} ${esc(i.title)}</h3><div class="dim sm">${facts(i.author, i.lines && `${de(i.lines)} lines`, !i.head.startsWith("new:") && `Commit ${i.head.slice(0, 7)}`)}</div></div>${CLOSE}</div>
    <div class="body"><div class="row wrapf"><span class="tag ${LV[d.stage] ?? ""}">${LN[d.stage]}</span><span class="grow">${esc(d.reason)}</span></div>
      ${when(detail.personalLogin, () => banner("warn", `GitHub actions use @${esc(detail.personalLogin)} for this session.`))}
    ${when(i.sensitive, () => banner("warn", "Touches a sensitive path or a large number of files. Check the diff."))}
    <div class="row wrapf">${mainButtons(detail, pr)}${sideButtons(detail, pr)}</div>
    ${when(task?.body, () => `<div class="card pad"><p class="pre">${esc(task.body)}</p></div>`)}${each(runs, runCard) || '<p class="dim">No agent has worked on this yet.</p>'}</div>`);
}

function modal(id, title, body, btn, icon) {
  show(`<form id="${id}"><div class="head"><h2 class="grow">${title}</h2>${CLOSE}</div><div class="body">${body}<div><button class="btn go">${I(icon)}${btn}</button></div></div></form>`);
  $("dlg").querySelector("[autofocus]").focus();
}
function newFlow(repo = "") {
  const pick = (k, t, d) => `<button type="button" class="card pickcard" data-source="${k}" aria-pressed="${source === k}">${I(k)}<span class="hi b">${t}</span><span class="dim sm">${d}</span></button>`;
  modal("create", "New workflow", `<div class="grid3">${pick("prs", "Pull Requests", "Review, fix, and merge")}${pick("issues", "Issues", "Build, review, and open a PR")}${pick("tasks", "Custom tasks", "Describe the task and let agents build it")}</div>
    <label class="f">GitHub repository<input name="repo" value="${esc(repo)}" placeholder="owner/repo" required autocomplete="off" autofocus></label><p class="dim sm">New workflows start paused. Configure the workflow, then click Start.</p>`, "Create", "plus");
}
const taskFields = (title = "", body = "") => `<label class="f">What should the agent build?<input name="title" required maxlength="200" value="${esc(title)}" autocomplete="off" autofocus></label><label class="f">Details, constraints, acceptance criteria<textarea name="body" maxlength="16000" rows="8">${esc(body)}</textarea></label>`;
const newTask = () => modal("addtask", "New task", taskFields(), "Add", "plus");
const editTask = (t) => modal("edittask", "Edit task", taskFields(t.title, t.body) + '<p class="dim sm">Editing this task restarts the build from scratch.</p>', "Save", "check");
