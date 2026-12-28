//! A bare mirror and two private indexes keep Git metadata, credentials and omitted
//! blobs out of the directory an agent is allowed to see.
use crate::{
    Fault,
    github::Identity,
    installation::Installation,
    model::*,
    private_dir,
    process::{Cancel, Tools, output},
    shorten,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

const TREE: [&str; 10] = [
    "-c",
    "core.bare=false",
    "-c",
    "core.symlinks=false",
    "-c",
    "core.fileMode=false",
    "-c",
    "core.autocrlf=false",
    "-c",
    "core.longpaths=true",
];
const DIFF: [&str; 4] = ["diff", "--no-ext-diff", "--no-textconv", "--no-color"];
const NULL: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };
const SOURCE: &str = "js jsx ts tsx mjs mts cjs cts mjsx mtsx cjsx ctsx rs c h cc cpp hpp cxx hxx cu cuh s asm go py rb java kt swift cs fs php scala sh ps1 lua zig sql vue css html m mm dts dtsi";

#[derive(Clone, Debug, Serialize)]
pub struct RuleText {
    pub file: String,
    pub text: String,
}
#[derive(Default, Debug)]
pub struct Prepared {
    pub dir: PathBuf,
    pub base_sha: String,
    pub diff: String,
    pub compact: Option<String>,
    pub delta_from: Option<String>,
    pub rules: Vec<RuleText>,
    pub tree: String,
    pub small: String,
    pub parents: Vec<String>,
    pub conflicts: Vec<String>,
    pub conflict_text: String,
    pub blocked: Option<String>,
    omitted: HashSet<String>,
    index: PathBuf,
}
impl Prepared {
    pub fn shown_diff(&self) -> &str {
        self.compact.as_deref().unwrap_or(&self.diff)
    }
    pub fn saved(&self) -> usize {
        self.diff.len().saturating_sub(self.shown_diff().len())
    }
    fn index_changes(&self, raw: &str) -> Result<(Vec<String>, String)> {
        let mut parts = raw.split_terminator('\0');
        let mut files = Vec::new();
        let mut info = String::new();
        while let Some(meta) = parts.next() {
            let cols: Vec<_> = meta.split_whitespace().collect();
            ensure!(cols.len() == 5, "Invalid Git diff");
            let path = parts.next().context("Missing changed path")?;
            ensure!(
                !self.omitted.contains(path),
                "Agents cannot replace omitted files: {path}"
            );
            let mode = if cols[4] == "D" { "0" } else { cols[1] };
            ensure!(
                !matches!(mode, "120000" | "160000") && !matches!(cols[0], ":120000" | ":160000"),
                "Agents cannot modify links or submodules: {path}"
            );
            files.push(path.to_owned());
            info.push_str(&format!("{mode} {}\t{path}\0", cols[3]));
        }
        Ok((files, info))
    }
}
pub struct Change {
    pub sha: String,
    pub files: Vec<String>,
}
pub trait Workspace: Send + Sync {
    fn prepare(
        &self,
        i: &Item,
        f: &Flow,
        id: i64,
        merge: bool,
        cancel: &Cancel,
        progress: &dyn Fn(&str),
    ) -> Result<Prepared>;
    fn commit(
        &self,
        repo: &str,
        id: i64,
        w: &Prepared,
        message: &str,
        who: &Identity,
        cancel: &Cancel,
    ) -> Result<Option<Change>>;
    fn patch(&self, repo: &str, from: &str, to: &str) -> Result<String>;
    fn push(
        &self,
        repo: &str,
        sha: &str,
        target: &str,
        branch: &str,
        cancel: &Cancel,
    ) -> Result<()>;
    fn cleanup(&self, id: i64);
}
pub struct Git {
    tools: Tools,
    app: Option<Arc<Installation>>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    #[cfg(test)]
    pub local: Option<PathBuf>,
}

fn oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|c| c.is_ascii_hexdigit())
}
fn utf8(p: &Path) -> Result<&str> {
    p.to_str().context("Git requires a UTF-8 data directory")
}
fn text(raw: Vec<u8>) -> Result<String> {
    String::from_utf8(raw).context("Non-UTF-8 Git path or text requires manual review")
}
fn command(cmd: &mut Command, input: &str, secs: u64, cancel: &Cancel) -> Result<String> {
    text(output(cmd, input, secs, cancel, &[])?)
}

impl Git {
    pub fn new(tools: Tools, app: Option<Arc<Installation>>) -> Self {
        Self {
            tools,
            app,
            locks: Mutex::default(),
            #[cfg(test)]
            local: None,
        }
    }
    fn mirror(&self, repo: &str) -> Result<PathBuf> {
        ensure!(valid_repo(repo), "Invalid repository");
        Ok(self
            .tools
            .data
            .join("git")
            .join(format!("{}.git", repo.replace('/', "__"))))
    }
    fn job(&self, id: i64) -> PathBuf {
        self.tools.data.join("jobs").join(id.to_string())
    }
    fn cli(&self) -> Result<Command> {
        let mut cmd = self.tools.command("git")?;
        for (k, _) in std::env::vars_os() {
            let key = k.to_string_lossy().to_ascii_uppercase();
            if key.starts_with("GIT_") || key.starts_with("GH_") || key.starts_with("GITHUB_") {
                cmd.env_remove(k);
            }
        }
        cmd.env("GIT_CONFIG_GLOBAL", NULL)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args([
                "-c",
                "core.quotePath=false",
                "-c",
                &format!("core.hooksPath={NULL}"),
                "-c",
                "protocol.ext.allow=never",
            ]);
        Ok(cmd)
    }
    fn at(&self, repo: &str) -> Result<Command> {
        let mut cmd = self.cli()?;
        cmd.arg("-C").arg(self.mirror(repo)?);
        Ok(cmd)
    }
    fn url(&self, repo: &str) -> Result<String> {
        ensure!(valid_repo(repo), "Invalid repository");
        #[cfg(test)]
        if let Some(p) = &self.local {
            return Ok(utf8(p)?.to_owned());
        }
        Ok(format!("https://github.com/{repo}.git"))
    }
    fn auth(&self, cmd: &mut Command, repo: &str) -> Result<()> {
        cmd.args([
            "-c",
            "credential.helper=",
            "-c",
            "credential.helper=!gh auth git-credential",
        ]);
        cmd.env("GH_HOST", "github.com")
            .env("GH_PROMPT_DISABLED", "1");
        if let Some(app) = &self.app {
            app.apply(repo, cmd)?;
        }
        Ok(())
    }
    fn repository_lock(&self, repo: &str) -> Arc<Mutex<()>> {
        self.locks
            .lock()
            .unwrap()
            .entry(repo.to_ascii_lowercase())
            .or_default()
            .clone()
    }
    fn fetch(
        &self,
        i: &Item,
        pr: bool,
        cancel: &Cancel,
        progress: &dyn Fn(&str),
    ) -> Result<String> {
        ensure!(
            valid_branch(&i.base) && i.number > 0,
            "Invalid base branch or item"
        );
        let repo = &i.repo;
        let path = self.mirror(repo)?;
        let lock = self.repository_lock(repo);
        let _hold = loop {
            cancel.check()?;
            match lock.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::Poisoned(_)) => bail!("Git lock failed"),
                Err(_) => thread::sleep(Duration::from_millis(100)),
            }
        };
        let url = self.url(repo)?;
        if !path.exists() {
            progress("Downloading repository for the first time");
            let root = path.parent().unwrap();
            private_dir(root)?;
            let tmp = tempfile::Builder::new().prefix("clone-").tempdir_in(root)?;
            let mut clone = self.cli()?;
            self.auth(&mut clone, repo)?;
            command(
                clone
                    .args([
                        "clone",
                        "-q",
                        "--bare",
                        "--no-tags",
                        "--single-branch",
                        &url,
                    ])
                    .arg(tmp.path()),
                "",
                1200,
                cancel,
            )?;
            fs::rename(tmp.path(), &path)?;
        }
        progress("Fetching commits");
        let base = format!("refs/tg/base/{}", i.base);
        let mut fetch = self.at(repo)?;
        self.auth(&mut fetch, repo)?;
        fetch.args([
            "fetch",
            "-q",
            "--no-tags",
            &url,
            &format!("+refs/heads/{}:{base}", i.base),
        ]);
        if pr {
            fetch.arg(format!(
                "+refs/pull/{}/head:refs/tg/pr/{}",
                i.number, i.number
            ));
        }
        command(&mut fetch, "", 300, cancel)?;
        if pr && self.rev(repo, &format!("refs/tg/pr/{}", i.number), cancel)? != i.head {
            bail!(Fault::Moved);
        }
        self.rev(repo, &base, cancel)
    }
    fn rev(&self, repo: &str, r: &str, cancel: &Cancel) -> Result<String> {
        let v = command(
            self.at(repo)?
                .args(["rev-parse", "--verify", "--end-of-options", r]),
            "",
            60,
            cancel,
        )?;
        ensure!(oid(v.trim()), "Missing commit");
        Ok(v.trim().into())
    }
    fn omit(&self, repo: &str, tree: &str, cancel: &Cancel) -> Result<HashSet<String>> {
        let mut big = HashSet::new();
        let listing = command(
            self.at(repo)?.args(["ls-tree", "-r", "-l", "-z", tree]),
            "",
            60,
            cancel,
        )?;
        for line in listing.split_terminator('\0') {
            let (meta, path) = line.split_once('\t').context("Invalid Git tree")?;
            let mut cols = meta.split_whitespace();
            let sha = cols.nth(2).context("Missing blob")?;
            let Some(size) = cols.next().and_then(|v| v.parse::<usize>().ok()) else {
                continue;
            };
            if size <= 400_000 {
                continue;
            }
            let ext = path
                .rsplit_once('.')
                .map(|(_, e)| e.to_ascii_lowercase())
                .unwrap_or_default();
            if size <= 8_000_000
                && SOURCE.split_whitespace().any(|e| e == ext)
                && !output(
                    self.at(repo)?.args(["cat-file", "blob", sha]),
                    "",
                    60,
                    cancel,
                    &[],
                )?
                .contains(&0)
            {
                continue;
            }
            big.insert(path.to_owned());
        }
        Ok(big)
    }
    fn checkout(&self, repo: &str, w: &mut Prepared, cancel: &Cancel) -> Result<()> {
        let src = w.dir.join("src");
        private_dir(&src)?;
        let run = |args: &[&str], input: &str| {
            command(
                self.at(repo)?.env("GIT_INDEX_FILE", &w.index).args(args),
                input,
                180,
                cancel,
            )
        };
        run(&["read-tree", &w.tree], "")?;
        w.omitted = self.omit(repo, &w.tree, cancel)?;
        if !w.omitted.is_empty() {
            let zero = "0".repeat(w.tree.len());
            let input = w
                .omitted
                .iter()
                .map(|p| format!("0 {zero}\t{p}\0"))
                .collect::<String>();
            run(&["update-index", "-z", "--index-info"], &input)?;
        }
        command(
            self.at(repo)?
                .env("GIT_INDEX_FILE", &w.index)
                .args(TREE)
                .arg(format!("--work-tree={}", utf8(&src)?))
                .args(["checkout-index", "-a", "-q", "-u"]),
            "",
            180,
            cancel,
        )?;
        w.small = run(&["write-tree"], "")?.trim().into();
        if let Some(path) = w
            .conflicts
            .iter()
            .find(|p| w.omitted.contains(*p) || !src.join(p).is_file())
        {
            w.blocked = Some(format!("Conflict file unavailable: {path}"));
        } else if [
            "Cannot merge binary files",
            "CONFLICT (binary",
            "CONFLICT (submodule",
        ]
        .iter()
        .any(|s| w.conflict_text.contains(s))
        {
            w.blocked = Some("Binary or submodule conflict requires manual resolution.".into());
        }
        Ok(())
    }

    fn load_diff(
        &self,
        repo: &str,
        range: &str,
        w: &mut Prepared,
        compact: bool,
        cancel: &Cancel,
    ) -> Result<()> {
        w.diff = command(
            self.at(repo)?.args(DIFF).args([range, "--"]),
            "",
            60,
            cancel,
        )?;
        if compact && !w.diff.is_empty() {
            let compact = command(
                self.at(repo)?.args(DIFF).args(["-U1", range, "--"]),
                "",
                60,
                cancel,
            )?;
            if compact.len() < w.diff.len() {
                w.compact = Some(compact);
            }
        }
        Ok(())
    }

    fn stage_changes(
        &self,
        repo: &str,
        w: &Prepared,
        cancel: &Cancel,
    ) -> Result<(Vec<String>, String)> {
        let src = w.dir.join("src");
        command(
            self.at(repo)?
                .env("GIT_INDEX_FILE", &w.index)
                .args(TREE)
                .arg(format!("--work-tree={}", utf8(&src)?))
                .args(["add", "-A"]),
            "",
            180,
            cancel,
        )?;
        let after = command(
            self.at(repo)?
                .env("GIT_INDEX_FILE", &w.index)
                .arg("write-tree"),
            "",
            60,
            cancel,
        )?;
        let raw = command(
            self.at(repo)?.args([
                "diff-tree",
                "-r",
                "-z",
                "--no-renames",
                &w.small,
                after.trim(),
            ]),
            "",
            60,
            cancel,
        )?;
        w.index_changes(&raw)
    }
}

impl Workspace for Git {
    fn prepare(
        &self,
        i: &Item,
        f: &Flow,
        id: i64,
        merge: bool,
        cancel: &Cancel,
        progress: &dyn Fn(&str),
    ) -> Result<Prepared> {
        progress("Waiting for Git");
        let repo = &i.repo;
        let base = self.fetch(i, f.pr(), cancel, progress)?;
        let fresh = i.head.starts_with("new:");
        let tip = if fresh { &base } else { &i.head };
        ensure!(oid(tip) && (!fresh || !f.pr()), "Invalid revision");
        let dir = self.job(id);
        ensure!(!dir.exists(), "Workspace already in use");
        let mut w = Prepared {
            base_sha: base.clone(),
            index: dir.with_extension("index"),
            dir,
            parents: vec![tip.clone()],
            ..Default::default()
        };
        if !fresh {
            self.load_diff(
                repo,
                &format!("{base}...{tip}"),
                &mut w,
                f.economy.compact,
                cancel,
            )?;
        }
        for file in &f.rule_files {
            let text = command(
                self.at(repo)?
                    .args(["cat-file", "blob", &format!("{base}:{file}")]),
                "",
                60,
                cancel,
            )?;
            w.rules.push(RuleText {
                file: file.clone(),
                text,
            });
        }
        if merge {
            let raw = text(output(
                self.at(repo)?
                    .args(["merge-tree", "--write-tree", "--name-only", tip, &base]),
                "",
                120,
                cancel,
                &[1],
            )?)?;
            let (head, report) = raw.split_once("\n\n").unwrap_or((&raw, ""));
            let mut lines = head.lines();
            w.tree = lines.next().context("Missing merge tree")?.to_owned();
            ensure!(oid(&w.tree), "Invalid merge tree");
            w.parents.push(base);
            w.conflicts = lines.map(str::to_owned).collect();
            w.conflict_text = shorten(report, 4000);
        } else {
            w.tree = self.rev(repo, &format!("{tip}^{{tree}}"), cancel)?;
        }
        progress("Preparing workspace");
        self.checkout(repo, &mut w, cancel)?;
        Ok(w)
    }
    fn commit(
        &self,
        repo: &str,
        id: i64,
        w: &Prepared,
        message: &str,
        who: &Identity,
        cancel: &Cancel,
    ) -> Result<Option<Change>> {
        ensure!(w.blocked.is_none(), "Unresolved conflict");
        let (files, info) = self.stage_changes(repo, w, cancel)?;
        if files.is_empty() && w.parents.len() == 1 {
            return Ok(None);
        }
        let full = w.index.with_extension("index.full");
        let run = |args: &[&str], input: &str| {
            command(
                self.at(repo)?.env("GIT_INDEX_FILE", &full).args(args),
                input,
                60,
                cancel,
            )
        };
        run(&["read-tree", &w.tree], "")?;
        if !info.is_empty() {
            run(&["update-index", "-z", "--index-info"], &info)?;
        }
        let tree = run(&["write-tree"], "")?.trim().to_owned();
        if !w.conflicts.is_empty() {
            let mut check = self.at(repo)?;
            check
                .args(["grep", "-l", "-E", "^(<<<<<<<|>>>>>>>) ", &tree, "--"])
                .args(w.conflicts.iter().map(|s| format!(":(literal){s}")));
            let left = text(output(&mut check, "", 60, cancel, &[1])?)?;
            if !left.is_empty() {
                bail!(
                    "Conflict not fully resolved: {}",
                    left.trim()
                        .split_once(':')
                        .map_or(left.as_str(), |(_, p)| p)
                );
            }
        }
        let mut cmd = self.at(repo)?;
        cmd.args(["commit-tree", &tree]);
        for p in &w.parents {
            cmd.args(["-p", p]);
        }
        for role in ["AUTHOR", "COMMITTER"] {
            cmd.env(format!("GIT_{role}_NAME"), &who.name)
                .env(format!("GIT_{role}_EMAIL"), &who.email);
        }
        let sha = command(cmd.args(["-F", "-"]), message, 60, cancel)?
            .trim()
            .to_owned();
        ensure!(oid(&sha), "Git returned an invalid commit");
        command(
            self.at(repo)?
                .args(["update-ref", &format!("refs/tg/work/rust-{id}-{sha}"), &sha]),
            "",
            60,
            cancel,
        )?;
        Ok(Some(Change { sha, files }))
    }
    fn patch(&self, repo: &str, from: &str, to: &str) -> Result<String> {
        ensure!(oid(from) && oid(to), "Invalid patch revisions");
        command(
            self.at(repo)?.args(DIFF).args([from, to, "--"]),
            "",
            60,
            &Cancel::default(),
        )
    }
    fn push(
        &self,
        repo: &str,
        sha: &str,
        target: &str,
        branch: &str,
        cancel: &Cancel,
    ) -> Result<()> {
        ensure!(oid(sha) && valid_branch(branch), "Invalid push target");
        if let Some(app) = &self.app {
            ensure!(
                app.matches(repo) == app.matches(target),
                "Cannot push across GitHub App installation boundaries"
            );
        }
        let mut cmd = self.at(repo)?;
        self.auth(&mut cmd, repo)?;
        command(
            cmd.args([
                "push",
                "-q",
                "--no-verify",
                &self.url(target)?,
                &format!("{sha}:refs/heads/{branch}"),
            ]),
            "",
            300,
            cancel,
        )?;
        Ok(())
    }
    fn cleanup(&self, id: i64) {
        let path = self.job(id);
        let _ = fs::remove_dir_all(&path);
        for ext in ["index", "index.full", "index.lock", "index.full.lock"] {
            let _ = fs::remove_file(path.with_extension(ext));
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::process::exec;
    pub struct Fixture {
        pub git: Git,
        pub root: PathBuf,
        pub id: Identity,
        _temp: tempfile::TempDir,
    }
    impl Fixture {
        pub fn new() -> Result<Self> {
            let temp = tempfile::tempdir()?;
            let root = temp.path().join("remote");
            fs::create_dir(&root)?;
            let mut git = Git::new(Tools::new(temp.path()), None);
            git.local = Some(root.clone());
            let f = Self {
                git,
                root,
                id: Identity {
                    name: "Test".into(),
                    email: "test@example.invalid".into(),
                },
                _temp: temp,
            };
            f.run(&["init", "-b", "main", "-q"])?;
            f.put("AGENTS.md", "Base rule")?;
            f.put("a", "original\n")?;
            f.put("delete", "test")?;
            f.put("big.bin", &"x".repeat(500_000))?;
            f.save("base")?;
            f.run(&["checkout", "-qb", "feature"])?;
            Ok(f)
        }
        pub fn put(&self, file: &str, s: &str) -> Result<()> {
            Ok(fs::write(self.root.join(file), s)?)
        }
        pub fn run(&self, args: &[&str]) -> Result<String> {
            Ok(exec(
                Command::new("git")
                    .env("GIT_CONFIG_GLOBAL", NULL)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .current_dir(&self.root)
                    .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                    .args(args),
                "",
                30,
            )?
            .trim()
            .into())
        }
        pub fn save(&self, m: &str) -> Result<String> {
            self.run(&["add", "."])?;
            self.run(&["commit", "-qm", m])?;
            self.run(&["rev-parse", "HEAD"])
        }
        pub fn prepare(&self, merge: bool) -> Result<Prepared> {
            let head = self.run(&["rev-parse", "feature"])?;
            self.run(&["update-ref", "refs/pull/1/head", &head])?;
            self.run(&["checkout", "-q", "main"])?;
            let mut f = Flow::new("f", Source::Prs, "o/r");
            f.rule_files.push("AGENTS.md".into());
            f.economy.compact = true;
            self.git.prepare(
                &Item {
                    repo: f.repo.clone(),
                    number: 1,
                    base: "main".into(),
                    head,
                    ..Default::default()
                },
                &f,
                1,
                merge,
                &Cancel::default(),
                &|_| {},
            )
        }
    }
    #[test]
    fn git_commit_preserves_omissions_and_rejects_stale_push() -> Result<()> {
        let r = Fixture::new()?;
        r.put("a", "from PR\n")?;
        r.put("AGENTS.md", "Not a rule")?;
        r.put("large.rs", &"fn f() {}\n".repeat(50_000))?;
        let head = r.save("PR")?;
        let w = r.prepare(false)?;
        let src = w.dir.join("src");
        assert_eq!(w.rules[0].text, "Base rule");
        assert!(!src.join(".git").exists() && !src.join("big.bin").exists());
        assert!(src.join("large.rs").is_file());
        assert!(w.diff.contains("+from PR"));
        let cancel = Cancel::default();
        assert!(
            r.git
                .commit("o/r", 1, &w, "empty", &r.id, &cancel)?
                .is_none()
        );
        fs::write(src.join("a"), "changed\n")?;
        fs::write(src.join("ü test"), "ok")?;
        fs::remove_file(src.join("delete"))?;
        let c = r
            .git
            .commit("o/r", 1, &w, "First\n", &r.id, &cancel)?
            .unwrap();
        assert_eq!(c.files.len(), 3);
        r.git.push("o/r", &c.sha, "o/r", "feature", &cancel)?;
        assert_eq!(
            r.run(&["log", "-1", "--format=%an|%P", "feature"])?,
            format!("Test|{head}")
        );
        assert_eq!(r.run(&["cat-file", "-s", "feature:big.bin"])?, "500000");
        assert!(r.git.patch("o/r", &w.tree, &c.sha)?.contains("+changed"));
        let c2 = r
            .git
            .commit("o/r", 1, &w, "Other\n", &r.id, &cancel)?
            .unwrap();
        assert!(
            r.git
                .push("o/r", &c2.sha, "o/r", "feature", &cancel)
                .is_err()
        );
        r.git.cleanup(1);
        assert!(!w.dir.exists() && !w.index.exists());
        Ok(())
    }
    #[test]
    fn merge_requires_resolved_markers_and_two_parents() -> Result<()> {
        let r = Fixture::new()?;
        r.put("a", "change\n")?;
        let tip = r.save("feature")?;
        r.run(&["checkout", "-q", "main"])?;
        r.put("a", "base\n")?;
        r.put("b", "new")?;
        let base = r.save("main")?;
        let w = r.prepare(true)?;
        let c = Cancel::default();
        assert_eq!(w.conflicts, ["a"]);
        assert!(r.git.commit("o/r", 1, &w, "merge", &r.id, &c).is_err());
        fs::write(w.dir.join("src/a"), "both\n")?;
        let done = r.git.commit("o/r", 1, &w, "merge", &r.id, &c)?.unwrap();
        r.git.push("o/r", &done.sha, "o/r", "feature", &c)?;
        assert_eq!(
            r.run(&["log", "-1", "--format=%P", "feature"])?,
            format!("{tip} {base}")
        );
        assert_eq!(r.run(&["show", "feature:b"])?, "new");
        Ok(())
    }
    #[test]
    #[cfg(unix)]
    fn links_are_text_and_cannot_be_retargeted() -> Result<()> {
        let r = Fixture::new()?;
        std::os::unix::fs::symlink("/etc/hosts", r.root.join("link"))?;
        r.save("link")?;
        let w = r.prepare(false)?;
        let p = w.dir.join("src/link");
        assert!(!p.is_symlink());
        fs::write(p, "different")?;
        assert!(
            r.git
                .commit("o/r", 1, &w, "msg", &r.id, &Cancel::default())
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn binary_conflict_blocks_writer() -> Result<()> {
        let r = Fixture::new()?;
        r.put("big.bin", &"a".repeat(470_000))?;
        r.save("feature")?;
        r.run(&["checkout", "-q", "main"])?;
        r.put("big.bin", &"b".repeat(480_000))?;
        r.save("main")?;
        assert!(r.prepare(true)?.blocked.unwrap().contains("big.bin"));
        Ok(())
    }
}
