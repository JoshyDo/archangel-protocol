# ![Archangel Protocol — Your GitHub queue, live on your desktop](docs/flight.svg)

**Give every pull request the same review, from the first to the hundredth.** Archangel Protocol runs a fresh agent for each step, checks its answers against your rules, and shows you where work has stopped. You can also start with an issue or a local task and end with a pull request.

[Get started](#getting-started) · [Workflow rules](#workflow-rules-and-approvals) · [GitHub permissions](#for-maintainers) · [Build from source](#development) · [License](LICENSE)

![Dashboard with five active agents across review, tests and fixes, plus two PRs waiting for a decision](docs/dashboard.png)

*Desktop app with demo data. Select a stage to see its queue, or a PR number to inspect the work.*

## From a rule to a fix

| 01 · Set the rules | 02 · Inspect the patch |
| :--- | :--- |
| [![Workflow rules and publication controls](docs/rules.png)](docs/rules.png) | [![Review of PR 468 with the proposed queue fix and regression test](docs/review.png)](docs/review.png) |
| Jobs with equal priority must keep their arrival order. Every fix needs a regression test. | A reviewer spots a sort that can reorder jobs. Check the stable sort and the new test before choosing **Push fix**. |

**Archangel Protocol is free to use, including at work.** There are no paid features or subscriptions. You bring your own agent accounts, and your providers may charge for their services. The [source-available license](#license) prohibits reselling Archangel Protocol or offering it as a paid hosted service.

The desktop host schedules agents, checks their answers against your rules, and performs GitHub actions. The optional GitHub App gives the host a bot identity and a separate API quota. Installing it alone does not start any workflows. The host must be running.

## License

[Apache 2.0 with Commons Clause 1.0](LICENSE) permits internal use and modification. The restriction on selling the software also covers paid services whose value comes substantially from Archangel Protocol.

## For maintainers

The GitHub App requests these repository permissions:

| Permission | Access | Purpose |
| --- | --- | --- |
| Metadata, issues | Read | Discover repositories and read issues |
| Actions, checks, commit statuses | Read | Check CI and retrieve failed job logs |
| Contents | Read and write | Fetch code, push fixes, and merge approved changes |
| Pull requests | Read and write | Read reviews, post findings, and open PRs |

Selecting **All repositories** grants these permissions across the organization, including future repositories. Archangel Protocol only schedules work for configured repositories. GitHub enforces repository rules. The app does not request administration rights or configure bypasses.

The host makes outbound HTTPS requests. No webhook or inbound connection is required for local use. Selected model providers may receive code, descriptions, review comments, and CI log excerpts. Check your repository's data handling, review, attribution, and sign-off requirements before enabling automation.

To review the implementation, start with [authentication](src-tauri/src/installation.rs), [workflow decisions](src-tauri/src/decide.rs), [GitHub requests](src-tauri/src/github.rs), [publishing](src-tauri/src/engine/publish.rs), and [Git operations](src-tauri/src/workspace.rs).

## Getting started

1. If you're upgrading, read [Moving from version 2](#moving-from-version-2) first. Download a [release](https://github.com/JoshyDo/archangel-protocol/releases) or build locally. On Apple silicon with macOS 13 or later, drag Archangel Protocol from the DMG into Applications. On Windows x64, run the installer. On Linux x64, make the AppImage executable and launch it. Linux needs a desktop session with a Secret Service keyring to save credentials.
2. Install Git, the [GitHub CLI](https://cli.github.com/), and your agent CLIs. Run `gh auth login` and sign in to the agents. **Settings** shows which tools Archangel Protocol found. It does not check model quotas.
3. Create a workflow, select a source, and enter `owner/repo`. Under **Workflow**, choose filters, models, rules, and limits. Claude Code writes and OpenCode reviews by default. You can use one CLI for both roles.
4. Save and select **Start**. On the **Dashboard**, select a step to list items or a number to see findings, changes, and available actions.

The dashboard shows remaining GitHub REST and GraphQL quotas for the active identity, reset times, and daily workflow token and cost totals shared across repositories. Missing values stay unknown until GitHub reports them. The dashboard tracks items as they move between steps. Items appear directly at their destination when there is no connecting path. Green indicates active agents. Scroll horizontally for longer workflows. **Merged** links to the last 30 PRs merged by Archangel Protocol. **Pipeline** shows each agent's model, elapsed time, latest output, and usage. Some CLIs only report usage on completion.

## Workflow rules and approvals

The PR presets let you review manually, prepare fixes locally, or automatically merge after bot approval and passing CI. Presets change actions and enable CI checks. Stop the workflow before enabling auto-merge, review the settings, then save and restart it. You can turn auto-merge off while the workflow is running.

- **Filters:** Select multiple labels, authors, or checks. Suggestions come from repository labels, open items, and checks observed on open PRs and the default branch. You can enter missing names. A missing required check blocks progress.
- **Review bots:** Select up to ten accounts from open PR reviews and comments or enter their GitHub names. New workflows start with none selected. Existing workflows keep their selections. Only selected GitHub `Bot` accounts qualify.
- **Approvals:** By default, one selected bot's approval of the current commit or all configured review steps passing is sufficient. Valid objections from either side block merging. The first reviewer classifies unresolved bot findings as fixed, incorrect, or valid. If classification is disabled, every unresolved bot finding blocks merging. Acting on human feedback requires an explicit click.
- **Fixes:** Post findings or ask an agent to prepare a local commit. Failed CI and merge conflicts have separate rules. **Push fix** writes to the PR branch and triggers a new review. Archangel Protocol never force-pushes.
- **Issues and tasks:** Select issues individually by default. Local tasks start immediately in a running workflow. Fresh agents review the implementation. **Open PR** pushes a `taktgeber/…` branch and creates a PR. Issue-based PRs include `Closes #…`. Check the base branch and destination first.

Posting, pushing, merging, and opening PRs require confirmation by default. You can automate each separately. Automatic merges initially require bot approval and are limited to six per hour. Setting the hourly merge or diff size limit to `0` removes that limit. Failing default-branch CI pauses automatic merges. Publishing code that touches sensitive paths requires manual approval.

**Drain** finishes active agents and GitHub actions, clears unused publishing approvals, and starts no further steps. **Stop** interrupts agents immediately, including during a drain. Neither option can recall requests already sent. Manually requested GitHub actions can still run while stopped. With background mode enabled, closing the window leaves the app running in the system tray. Quit from the tray to exit. Active workflows resume on launch.

## Multiple repositories

Stop the workflow and open **Workflow → Source → Additional repositories**. Select repositories or enter `owner/repo`, then choose **Apply → Save**. Suggestions include up to 100 recently updated repositories from the original owner. The original repository stays in the workflow. Removing another repository deletes its local tasks and history after confirmation.

Repository buttons switch views. Start, drain, stop, rules, agent slots, daily budgets, and hourly merge limits apply across the workflow. Items and approvals belong to one repository. Each repository supplies its own rule files and stores its own base branch and push destination for issues and tasks.

Archangel Protocol adjusts scan frequency to request cost and remaining GitHub quota. It pauses the affected API at 1% remaining and resumes when quota is available. After a push, it refreshes the affected PR directly.

## Models and costs

In **Settings** on the host, sign in through the browser using [Claude Code](https://claude.com/claude-code) or the [Codex CLI](https://developers.openai.com/codex/cli/) for ChatGPT (tested with 0.180.0). Archangel Protocol uses the existing Claude login, a separate Codex profile, and OpenCode's own configuration.

For metered billing, add an Anthropic or OpenAI API key and select the account and model for each step. API usage is billed separately and still requires the corresponding CLI. Archangel Protocol encrypts provider keys and device credentials in `credentials-v3.bin`. The encryption key lives in the system keychain. Each CLI manages its own login.

- **Model and fallback:** The host loads model catalogs at startup and on refresh. Claude also supports `opus`, `sonnet`, and `haiku`. Select a model again after changing agents. Saved models survive catalog failures. A listing does not guarantee account access. Writer fallbacks must use the same model family for PR attribution.
- **Review delay:** Wait up to 120 minutes for follow-up commits or bot approval to avoid unnecessary reviews.
- **Token Efficiency:** Maximum Quality includes the full diff. Balanced shortens responses and keeps one unchanged line on each side. Economy prefers a cheaper configured fallback for the first review of low-risk changes of up to 50 lines with no open threads and both prices configured. Existing workflows retain their settings.
- **Delta reviews:** Enable only if project rules permit. After an Archangel Protocol fix, the first reviewer may compare against its previous full approval if the base commit, rules, model, description, and other criteria match. Sensitive changes, missing approvals, and subsequent review steps require the full diff.
- **Per-run limit:** Enforcement starts at the next usage report. A limit of `0` means 150,000 weighted tokens in Economy and unlimited usage otherwise. Interrupted runs require manual review. Detected quota errors pause the model for at least 30 minutes. Cached reads count at one tenth of their token count.
- **Daily budgets:** Token and dollar limits block new starts. For a dollar limit, enter a rate per million weighted tokens for every model, including fallbacks. Reported costs take precedence over estimates. Unknown costs block starts when a dollar limit applies. Running agents can exceed budgets. These estimates also apply to subscriptions and are not invoices.
- **History → Token Efficiency:** Review the past 24 hours by model and step. Totals include failed and discarded runs. Omitted diff bytes divided by four estimate avoided input tokens. Providers report cache hits. Actual savings depend on additional code reads.

## Optional GitHub App

On the host, put `github-app.json` and the app's private key, `github-app.pem`, in the data directory (`~/.taktgeber` by default). Restrict the key to your user account. Replace the example values with the organization login, numeric organization ID, and GitHub App ID:

```json
{"owner":"example","ownerId":123,"appId":456}
```

At startup, Archangel Protocol encrypts the key using the system keychain, verifies the encrypted copy, and removes the PEM file. Check **Settings** for connection status. Never commit or distribute these files.

The host requests short-lived installation tokens and renews them as needed. Pending installation or authentication errors block repository operations for the configured organization. Archangel Protocol blocks pushes across the installation boundary, including external forks. Other repositories, personal account lookups, and updates continue to use the local `gh` login.

With workflows stopped and hosting off, choose **Settings → GitHub App → Use personal GitHub…** to use your GitHub CLI identity for this session. Check the account and saved rules before starting. Automatic actions run in your name. Quitting restores the GitHub App and stops workflows.

## Notifications and updates

Both are optional under **Settings**. **Signal · Note to Self** requires a signed-in `signal-cli` with JSON-RPC at `http://localhost:7583/api/v1/rpc` on the host. Messages include counts of errors, pending decisions, and completed PRs, plus workflow names for decisions. Error details stay local.

Automatic updates check stable releases in `JoshyDo/archangel-protocol` through `gh` at startup and every six hours. Each device needs read access. You can also check manually. Archangel Protocol verifies the SHA-256 checksum and installs the download on quit. The installation directory must be writable. Linux updates require an AppImage.

## Optional remote devices

Sharing is off by default. The host runs agents and GitHub actions. Connected devices only need Archangel Protocol. They can edit workflows, push, and merge, so only connect trusted devices.

1. Configure an HTTPS reverse proxy on a dedicated origin such as `https://archangel-protocol.example.org`, with no path prefix. Forward requests to `http://127.0.0.1:47631`. The host must reach the HTTPS address itself. Use a valid certificate and disable response caching and credential logging.
2. Create a **Web application** OAuth client in [Google Cloud](https://console.cloud.google.com/auth/clients). Register exactly `http://127.0.0.1:47632/google` as the redirect URI. In testing mode, add your account as a test user. The browser redirects locally on each device.
3. In host settings, open the Google account and devices section. Set up this device as the host, enter the HTTPS address, client ID, and client secret, and sign in with Google. Leave the host running.
4. Stop local workflows on each additional device. Connect with Google, enter the host address, and use the same account. After restart, the device shows the host's workflows. Its local data stays separate.

Sessions last 30 days. Disconnecting or signing out never starts local agents. Switch back to local mode explicitly in settings. Disabling sharing on the host revokes device access. There is no central registry. Configure only one host.

## Data and execution limits

Each agent receives the rules afresh. Missing responses to rules or bot findings invalidate the review. Archangel Protocol limits concurrency globally and per workflow, terminates idle or overdue processes, and pauses on model outages.

Agents use file tools in isolated copies. Recognized source files are available up to 8,000,000 bytes and other files up to 400,000 bytes. Rules come from the target branch. Agents do not run project commands or tests. Check CI before merging.

The SQLite database, Git mirrors, and local commits live in `~/.taktgeber`. Quit before backing up the whole directory. On a new host, configure credentials and sharing again. Keep credential files on their original device. `TAKTGEBER_DATA` sets an absolute path for a separate profile. `TAKTGEBER_GIT`, `TAKTGEBER_GH`, `TAKTGEBER_OPENCODE`, `TAKTGEBER_CLAUDE`, and `TAKTGEBER_CODEX` override CLI paths.

## Moving from version 2

1. Drain running workflows and quit version 2 from the tray. Back up `~/.taktgeber` on the same machine. Keep the old app until you have checked the new one. Use only one version at a time.
2. Check for `access.bin` and `github-app.bin` in your data directory. If neither exists, skip the credential import. If you have only `github-app.bin`, you can supply the original PEM as described under [Optional GitHub App](#optional-github-app) instead. Without a key, operations for that organization stay blocked.
3. If you have `access.bin`, import it before opening version 3. This preserves your device role, sharing settings and provider keys. The importer also handles `github-app.bin` if present. It runs once on the original device, with the original user account and unlocked keychain. See the command below.
4. On first opening a version 2 database, Archangel Protocol creates and verifies `taktgeber-pre-v3.db` in the same directory. It keeps workflows, history, tasks and commits, stops workflows, discards pending publishing approvals and invalidates interrupted runs. Check **Settings**, including launch at login and GitHub App status, before starting workflows again.

For the optional import, run [tools/migrate-v2.cjs](tools/migrate-v2.cjs) from this checkout with the version 2 Electron runtime. Pass the absolute path to your trusted version 3 executable. For example, on macOS:

```sh
npx --yes electron@45.8.2 tools/migrate-v2.cjs "/Applications/Archangel Protocol.app/Contents/MacOS/archangel-protocol"
```

Omit the executable path to use a local `src-tauri/target/release` build. The helper uses Electron's `safeStorage` to read the old files and passes the data through a pipe directly to the Rust importer. It retains the original files. The app itself runs without Electron. For rollback, quit version 3 and restore the whole pre-upgrade backup before opening version 2.

## Development

Install the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/) for your platform, Rust 1.92 or newer, and Node.js 24 or newer for UI tests and the build CLI. Linux builds also need `libdbus-1-dev`. The [Rust library](src-tauri/src/lib.rs) runs independently of the [desktop shell](src-tauri/src/desktop.rs). The shell loads the bundled [UI](ui/index.html) in the system WebView.

```sh
node --test test/*.test.mjs
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets --all-features -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --locked --all-features
cargo test --manifest-path src-tauri/Cargo.toml --locked --no-default-features
```

Set `TAKTGEBER_DATA` to a new, empty directory for development. The optional migration test takes a read-only, offline version 2 database snapshot and works on its own temporary copy. Example for macOS or Linux:

```sh
ARCHANGEL_V2_DB=/path/to/snapshot.db cargo test --manifest-path src-tauri/Cargo.toml --locked --no-default-features --test migration -- --ignored
TAKTGEBER_DATA="$(mktemp -d)" npx --yes @tauri-apps/cli@2.13.1 dev
npx --yes @tauri-apps/cli@2.13.1 build --ci --bundles app,dmg -- --locked
```

Use `--bundles nsis` on Windows and `--bundles appimage` on Linux. Set `APPLE_SIGNING_IDENTITY=-` for a local ad hoc macOS build. Local macOS packages are not notarized. The Windows installer is unsigned.

The [Desktop workflow](.github/workflows/desktop.yml) checks pull requests and pushes to `main`, builds all three platforms, and retains artifacts for three days. A `vX.Y.Z` tag matching `src-tauri/Cargo.toml` publishes the four packages after successful builds, including the macOS update ZIP.
