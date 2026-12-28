"use strict";
const providers = { claude: "Claude", codex: "ChatGPT" };
const accountButton = (act, text, p = "", cls = "") => `<button class="btn ${cls}" data-act="${act}" data-provider="${p}">${text}</button>`;
function connectionStatus(host) {
  const error = S.offline || S.account.shareError;
  if (error) return banner("warn", esc(error));
  return host ? "<p>This host runs the agents. Devices signed in with your Google account can also push and merge.</p>" : "<p>Agents run on the host. Changes apply to all connected devices.</p>";
}
function accountPanel() {
  const { role, url, email } = S.account;
  const join = accountButton("join", "Connect with Google", "", "go");
  if (role === "local") return box(`<h2>Google account & devices</h2>
    <p>Only this device is active. Set it up as a host or connect to an existing one.</p>
    <div class="row wrapf">${accountButton("enable", "Set up this device as a host")}${join}</div>`);
  const host = role === "host";
  return box(`<h2>${host ? "Hosting on this device" : "Remote control"}</h2><div class="hi">${esc(email)}<div class="dim sm">${esc(url)}</div></div>
    ${connectionStatus(host)}
    <div class="row wrapf">${when(!host && S.offline, () => join)}${email ? accountButton("disconnect", host ? "Stop hosting" : "Sign out") : accountButton("local", "Switch to local mode")}</div>`);
}
function providerPanel() {
  const status = S.providers, local = S.account.role !== "remote";
  return `<h2>Model providers</h2>${each(Object.entries(providers), ([p, name]) => {
    const api = status.api.includes(p);
    const buttons = accountButton("loginProvider", "Sign in", p) + accountButton("key", api ? "Change key" : "API key", p) + when(api, () => accountButton("clearKey", "Remove", p, "ghost"));
    return box(`<div class="row wrapf"><div class="grow"><h3>${name}</h3><span class="dim sm">${esc(status[p] || "Checking sign-in …")} · ${api ? "API key saved" : "No API key"}</span></div>${local ? buttons : ""}</div>`);
  })}<div class="dim sm">Choose a subscription or API for each agent in the workflow. API use is billed separately. Manage sign-ins and keys on the host.</div>`;
}
function connectionForm(host) {
  const url = `<label class="f">Host HTTPS URL<input autofocus required type="url" name="url" placeholder="https://archangel-protocol.example.org" value="${esc(S.account.url)}"></label>`;
  const oauth = `<p>Use an HTTPS reverse proxy to forward requests to <code>127.0.0.1:47631</code>. In Google Cloud, create a Web application OAuth client with this redirect URI:</p>
    <code>http://127.0.0.1:47632/google</code>
    <label class="f">Google client ID<input name="id" required autocomplete="off"></label>
    <label class="f">Client secret<input name="secret" type="password" required autocomplete="off"></label>
    ${banner("warn", "Every device signed in with this Google account will have full control of workflows and GitHub actions.")}`;
  modal(host ? "enable" : "join", host ? "Set up host" : "Connect to host", url + (host ? oauth : "<p>Only connect to your own host. Sign in with the same Google account. The app will restart in remote mode.</p>"), "Sign in with Google", "out");
}
function githubPanel() {
  if (!S.githubApp || S.account.role === "remote") return "";
  const active = S.personalLogin;
  const note = active
    ? `Using <strong>@${esc(active)}</strong> for all repositories. Saved automation rules apply. Quitting restores the GitHub App and stops all workflows.`
    : "Temporarily use the active GitHub CLI account for all repositories. Saved automation rules stay intact.";
  const action = S.account.role === "host" ? "Stop hosting to switch accounts."
    : S.flows.some((f) => f.flow.on || f.draining || f.running.length) ? "Stop all workflows before switching accounts."
    : accountButton("personalSession", active ? "Return to GitHub App" : "Use personal GitHub…");
  return box(`<h2>GitHub App</h2><p>${esc(S.githubApp)}</p><p>${note}</p><div>${action}</div>`);
}

const accountActions = {
  async personalSession() {
    const login = S.personalLogin ? null : await api("personalAccount");
    const message = login
      ? `Use @${login} for all repositories until you quit? Workflows stay stopped until you start them. Saved rules can post, push, merge and open PRs automatically under your name. Your agents may still incur costs.`
      : "Restore the GitHub App? Workflows will stay stopped. Saved automation rules will apply on the next start.";
    if (!await ask(message)) return;
    await api("personalSession", { login });
    await load();
  },
  enable: () => connectionForm(true), join: () => connectionForm(false),
  key: ({ provider }) => modal("key", providers[provider], `<input type="hidden" name="provider" value="${provider}"><label class="f">API key<input type="password" name="key" autocomplete="off" required autofocus></label><p>Stored encrypted on this device. Used only when you select the API.</p>`, "Save", "check"),
  async clearKey({ provider }) {
    if (await ask(`Delete the API key for ${providers[provider]}?`)) { await api("providerKey", { provider, key: "" }); await load(); }
  },
  async loginProvider({ provider }) { toast("Finish signing in using your browser."); await api("providerLogin", { provider }); await load(); },
  async disconnect() {
    if (!await ask(S.account.role === "host" ? "Disconnect all devices? Local workflows will continue running." : "Sign out of this host?")) return;
    await api("disconnect"); await load();
  },
};

const HELP = { git: "git-scm.com", gh: "cli.github.com, then run “gh auth login” in a terminal", opencode: "opencode.ai", claude: "claude.com/claude-code", codex: "npm install -g @openai/codex" };
function settings() {
  const u = S.update;
  const start = `<div class="wrap"><h1>Settings</h1>${githubPanel()}${accountPanel()}
    <div class="card pad wrap"><div class="row sp"><h3>Archangel Protocol ${esc(u.version)}</h3><button class="btn" data-act="checkUpdate" ${u.busy || u.ready ? "disabled" : ""}>${I("refresh")}${u.busy ? "Checking …" : "Check for updates and download"}</button></div>
    <label class="sw"><span>Automatic updates<small>Check GitHub releases via gh every six hours. Download updates and install on quit.</small></span><input type="checkbox" role="switch" data-set="autoUpdate" ${u.auto ? "checked" : ""}></label>${when(u.text, () => `<p>${esc(u.text)}</p>`)}</div>`;
  if (S.offline) return start + "</div>";
  if (S.account.role === "remote") return start + providerPanel() + "</div>";
  const s = S.settings, sw = (k, t, d) => `<label class="sw"><span>${t}<small>${d}</small></span><input type="checkbox" role="switch" data-set="${k}" ${s[k] ? "checked" : ""}></label>`;
  const bad = Object.entries(S.system).filter(([, v]) => v !== "ok");
  return `${start}${providerPanel()}<h2>On this device</h2><div class="card pad wrap">
    ${sw("background", "Keep running in the background", "Keep Archangel Protocol in the menu bar or system tray when the window closes")}
    ${sw("awake", "Keep computer awake", "While a workflow is active. The display can turn off. Closing a laptop lid may still put it to sleep.")}
    ${sw("notify", "Notifications", "Notify me when something needs my attention and the window is in the background")}
    ${sw("signal", "Signal · Note to Self", "Send errors, pending decisions, and completed PR counts via local signal-cli (localhost:7583). Includes workflow names and counts.")}
    ${sw("login", "Launch at login", "Active workflows will resume automatically")}
    <label class="f" style="max-width:340px">Concurrent agents across all workflows<input type="number" min="1" max="20" data-set="maxAgents" value="${s.maxAgents}"></label></div>
    <h2>Tools</h2><div class="card pad">${each(bad, ([k, v]) => `<div class="kv"><span class="hi">${k}: ${esc(v)}</span><span class="dim">${HELP[k]}</span></div>`) || "All tools found. You only need the CLI for each selected agent."}</div></div>`;
}
