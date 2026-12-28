use crate::{
    budget::{Budget, Pool},
    installation::Installation,
    model::*,
    process::{Tools, exec},
    store::Task,
};
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    process::Command,
    sync::Arc,
};

const CHECKS:&str="statusCheckRollup{contexts(first:100){totalCount nodes{__typename
  ... on CheckRun{name status conclusion startedAt databaseId checkSuite{app{slug} workflowRun{workflow{name}}}}
  ... on StatusContext{context state createdAt}}}}";
const BASE: &str = "defaultBranchRef{target{... on Commit{CHECKS}}}";
const PR:&str="number title url state isDraft mergeable additions deletions headRefOid headRefName baseRefName maintainerCanModify author{login} body
  headRepository{nameWithOwner viewerPermission} labels(first:100){totalCount nodes{name}} files(first:100){totalCount nodes{path}}
  latestReviews(first:50){nodes{author{__typename login}}}
  latestOpinionatedReviews(first:50){totalCount nodes{state author{__typename login} commit{oid}}}
  reviewThreads(first:100){totalCount nodes{id isResolved DETAIL comments(first:1){nodes{author{__typename login} BODY}}}}
  commits(last:1){nodes{commit{CHECKS}}}";
const ISSUE:&str="number title url state body author{login} labels(first:100){totalCount nodes{name}} assignees(first:1){totalCount}
  closedByPullRequestsReferences(first:10,includeClosedPrs:false){nodes{number state}}";

#[derive(Clone, Debug)]
pub struct Repo {
    pub name: String,
    pub method: String,
    pub base: String,
    pub push_repo: String,
}
#[derive(Default)]
pub struct Scan {
    pub items: Vec<Item>,
    pub base: Vec<Check>,
    pub labels: Vec<String>,
    pub cost: i64,
}
pub struct Current {
    pub item: Option<Item>,
    pub base_red: Option<bool>,
}
pub struct Identity {
    pub name: String,
    pub email: String,
}
pub struct Pull {
    pub number: i64,
    pub url: String,
}

pub trait GitHub: Send + Sync {
    fn scan(&self, f: &Flow) -> Result<Scan>;
    fn one(&self, f: &Flow, n: i64) -> Result<Current>;
    fn repo_info(&self, repo: &str) -> Result<Repo>;
    fn has_file(&self, repo: &str, path: &str) -> Result<bool>;
    fn repositories(&self, repo: &str) -> Result<Vec<String>>;
    fn merge(&self, i: &Item, method: &str) -> Result<()>;
    fn comment(&self, i: &Item, text: &str) -> Result<()>;
    fn open_pr(&self, f: &Flow, branch: &str, title: &str, body: &str) -> Result<Pull>;
    fn log(&self, repo: &str, job: i64) -> Result<String>;
    fn identity(&self) -> Result<Identity>;
    fn budget(&self, repo: &str) -> &Budget;
    fn is_app(&self, _repo: &str) -> bool {
        false
    }
    fn configured(&self, _repo: &str) -> bool {
        true
    }
    fn installation(&self) -> Option<&Installation> {
        None
    }
    fn probe(&self, _repo: &str) {}
}

pub struct GithubClient {
    pub tools: Tools,
    pub app: Option<Arc<Installation>>,
    pub personal: Arc<Budget>,
    app_budget: Budget,
}
impl GithubClient {
    pub fn new(tools: Tools, app: Option<Arc<Installation>>, personal: Arc<Budget>) -> Self {
        Self {
            tools,
            app,
            personal,
            app_budget: Budget::default(),
        }
    }
    fn gh(&self, repo: &str) -> Result<Command> {
        let mut cmd = self.tools.command("gh")?;
        cmd.env("GH_HOST", "github.com")
            .env("GH_PROMPT_DISABLED", "1");
        if let Some(app) = &self.app {
            app.apply(repo, &mut cmd)?;
        }
        Ok(cmd)
    }
    fn api(&self, repo: &str, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        let mut args = vec!["-X", method, path];
        if body.is_some() {
            args.extend(["--input", "-"]);
        }
        let text = self.budget(repo).request(
            Pool::Rest,
            || self.gh(repo),
            &args,
            &body.map(|b| b.to_string()).unwrap_or_default(),
            60,
        )?;
        if text.trim().is_empty() {
            Ok(Value::Null)
        } else {
            Ok(serde_json::from_str(&text)?)
        }
    }
    fn graphql(
        &self,
        repo: &str,
        query: &str,
        mut variables: Value,
        cost: &mut i64,
    ) -> Result<Value> {
        let (owner, name) = repo.split_once('/').context("Invalid repository")?;
        variables["o"] = json!(owner);
        variables["r"] = json!(name);
        let text = self.budget(repo).request(
            Pool::Graph,
            || self.gh(repo),
            &["graphql", "--input", "-"],
            &json!({"query":query,"variables":variables}).to_string(),
            90,
        )?;
        let mut v: Value = serde_json::from_str(&text)?;
        *cost += v["data"]["rateLimit"]["cost"].as_i64().unwrap_or(1);
        if let Some(msg) = v["errors"][0]["message"].as_str() {
            bail!("{msg}");
        }
        ensure!(v["data"]["repository"].is_object(), "Repository not found");
        Ok(v["data"]["repository"].take())
    }
    fn parse(&self, f: &Flow, n: &Value, permission: &Value) -> Result<Item> {
        if f.pr() {
            let other = n["headRepository"]["nameWithOwner"].as_str().unwrap_or("");
            to_pr(
                f,
                n,
                permission.as_str().unwrap_or(""),
                self.is_app(&f.repo) == self.is_app(other),
            )
        } else {
            to_issue(f, n)
        }
    }
}

fn nodes(v: &Value) -> &[Value] {
    v["nodes"].as_array().map(Vec::as_slice).unwrap_or_default()
}
fn incomplete(v: &Value) -> bool {
    v["totalCount"].as_u64().unwrap_or(0) > nodes(v).len() as u64
}
fn string(v: &Value) -> String {
    v.as_str().unwrap_or("").to_owned()
}
fn required(v: &Value, key: &str) -> Result<String> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .with_context(|| format!("Missing GitHub field: {key}"))
}
fn cursor(page: &Value) -> Result<Option<String>> {
    match page["pageInfo"]["hasNextPage"]
        .as_bool()
        .context("Incomplete GitHub page")?
    {
        true => Ok(Some(required(&page["pageInfo"], "endCursor")?)),
        false => Ok(None),
    }
}
fn labels(v: &Value) -> Vec<String> {
    nodes(v)
        .iter()
        .filter_map(|l| l["name"].as_str().map(str::to_owned))
        .collect()
}
fn check_state(n: &Value, run: bool) -> &'static str {
    if run && n["status"] != "COMPLETED" {
        return "pending";
    }
    match n[if run { "conclusion" } else { "state" }]
        .as_str()
        .unwrap_or("")
    {
        "SUCCESS" | "NEUTRAL" | "SKIPPED" => "ok",
        "PENDING" | "EXPECTED" => "pending",
        _ => "fail",
    }
}
fn check_list(rollup: &Value) -> Vec<Check> {
    let contexts = &rollup["contexts"];
    let mut latest = BTreeMap::new();
    for n in nodes(contexts) {
        let run = n["__typename"] == "CheckRun";
        let (name, group, time) = if run {
            (
                &n["name"],
                n["checkSuite"]["workflowRun"]["workflow"]["name"]
                    .as_str()
                    .unwrap_or(""),
                &n["startedAt"],
            )
        } else {
            (&n["context"], "status", &n["createdAt"])
        };
        let name = string(name);
        let time = time.as_str().unwrap_or("9999");
        let key = (group, name.clone());
        if latest.get(&key).is_some_and(|(at, _)| *at > time) {
            continue;
        }
        let state = check_state(n, run);
        let job = if state == "fail" && n["checkSuite"]["app"]["slug"] == "github-actions" {
            n["databaseId"].as_i64()
        } else {
            None
        };
        latest.insert(
            key,
            (
                time,
                Check {
                    name,
                    state: state.into(),
                    job,
                },
            ),
        );
    }
    let mut list = latest.into_values().map(|(_, c)| c).collect::<Vec<_>>();
    if incomplete(contexts) {
        list.push(Check {
            name: "more than 100 checks".into(),
            state: "pending".into(),
            job: None,
        });
    }
    list
}
fn writes(p: &str) -> bool {
    matches!(p, "ADMIN" | "MAINTAIN" | "WRITE")
}

fn sensitive_files(f: &Flow, files: &Value) -> bool {
    files.is_null()
        || incomplete(files)
        || nodes(files)
            .iter()
            .any(|v| v["path"].as_str().is_none_or(|p| f.sensitive(p)))
}
fn opinion(i: &mut Item, r: &Value, bot: bool) {
    if r["state"] == "CHANGES_REQUESTED" {
        if bot {
            i.bot = "changes".into();
        } else {
            i.human_changes = true;
        }
    } else if bot && r["state"] == "APPROVED" && r["commit"]["oid"] == i.head && i.bot != "changes"
    {
        i.bot = "approved".into();
    }
}
fn to_pr(f: &Flow, n: &Value, permission: &str, same_identity: bool) -> Result<Item> {
    let head = required(n, "headRefOid")?;
    let repo = &n["headRepository"];
    let head_repo = string(&repo["nameWithOwner"]);
    let can_push = same_identity
        && valid_repo(&head_repo)
        && (writes(repo["viewerPermission"].as_str().unwrap_or(""))
            || (n["maintainerCanModify"] == true && writes(permission)));
    let mut i = Item {
        flow: f.id.clone(),
        repo: f.repo.clone(),
        number: n["number"].as_i64().context("Missing PR number")?,
        title: required(n, "title")?,
        url: string(&n["url"]),
        body: string(&n["body"]),
        author: n["author"]["login"].as_str().unwrap_or("ghost").into(),
        origin: head.clone(),
        head,
        base: required(n, "baseRefName")?,
        head_ref: string(&n["headRefName"]),
        head_repo,
        can_push,
        draft: n["isDraft"].as_bool().unwrap_or(true),
        mergeable: n["mergeable"].as_str().unwrap_or("UNKNOWN").into(),
        lines: n["additions"].as_i64().unwrap_or_default()
            + n["deletions"].as_i64().unwrap_or_default(),
        labels: labels(&n["labels"]),
        checks: check_list(&n["commits"]["nodes"][0]["commit"]["statusCheckRollup"]),
        bot: "none".into(),
        sensitive: sensitive_files(f, &n["files"]),
        human_changes: ["reviewThreads", "latestOpinionatedReviews", "labels"]
            .iter()
            .any(|key| incomplete(&n[*key])),
        ..Default::default()
    };
    collect_reviews(f, n, &mut i)?;
    Ok(i)
}
fn collect_reviews(f: &Flow, n: &Value, i: &mut Item) -> Result<()> {
    let selected: BTreeSet<_> = f.review.bots.iter().map(|s| bot_login(s)).collect();
    let mut bots = BTreeSet::new();
    let mut selected_bot = |a: &Value| {
        if a["__typename"] != "Bot" {
            return false;
        }
        let name = bot_login(a["login"].as_str().unwrap_or_default());
        if name.is_empty() {
            return false;
        }
        bots.insert(name.clone());
        selected.contains(&name)
    };
    for r in nodes(&n["latestReviews"]) {
        selected_bot(&r["author"]);
    }
    for r in nodes(&n["latestOpinionatedReviews"]) {
        opinion(i, r, selected_bot(&r["author"]));
    }
    for t in nodes(&n["reviewThreads"]) {
        let first = &t["comments"]["nodes"][0];
        let bot = selected_bot(&first["author"]);
        if t["isResolved"] == true {
            continue;
        }
        let thread = Thread {
            id: required(t, "id")?,
            path: string(&t["path"]),
            line: t["line"].as_i64(),
            text: string(&first["body"]),
        };
        if bot {
            i.bot_threads.push(thread);
        } else {
            i.human_threads.push(thread);
        }
    }
    i.review_bots = bots.into_iter().collect();
    Ok(())
}

pub fn work_item(f: &Flow, t: &Task) -> Item {
    let hash = format!("{:x}", Sha256::digest(format!("{}\0{}", t.title, t.body)));
    let head = format!("new:{}", &hash[..16]);
    Item {
        flow: f.id.clone(),
        repo: f.repo.clone(),
        number: t.number,
        title: t.title.clone(),
        body: t.body.clone(),
        head: head.clone(),
        origin: head,
        base: f.base.clone(),
        mergeable: "MERGEABLE".into(),
        bot: "none".into(),
        head_repo: f.push_repo.clone(),
        can_push: true,
        ..Default::default()
    }
}
fn to_issue(f: &Flow, n: &Value) -> Result<Item> {
    ensure!(!incomplete(&n["labels"]), "Issue has more than 100 labels");
    let t = Task {
        number: n["number"].as_i64().context("Missing issue number")?,
        title: required(n, "title")?,
        body: string(&n["body"]),
        created: 0,
    };
    Ok(Item {
        url: string(&n["url"]),
        author: n["author"]["login"].as_str().unwrap_or("ghost").into(),
        labels: labels(&n["labels"]),
        assigned: n["assignees"]["totalCount"].as_i64().unwrap_or_default() > 0,
        linked_pr: nodes(&n["closedByPullRequestsReferences"])
            .iter()
            .find(|p| p["state"] == "OPEN")
            .and_then(|p| p["number"].as_i64()),
        ..work_item(f, &t)
    })
}

fn fields(pr: bool, full: bool) -> String {
    if !pr {
        return ISSUE.into();
    }
    PR.replace("CHECKS", CHECKS)
        .replace("DETAIL", if full { "path line" } else { "" })
        .replace("BODY", if full { "body" } else { "" })
}
fn branch_checks(data: &Value) -> Vec<Check> {
    check_list(&data["defaultBranchRef"]["target"]["statusCheckRollup"])
}

impl GitHub for GithubClient {
    fn budget(&self, repo: &str) -> &Budget {
        if self.is_app(repo) {
            &self.app_budget
        } else {
            &self.personal
        }
    }
    fn is_app(&self, repo: &str) -> bool {
        self.app.as_ref().is_some_and(|a| a.matches(repo))
    }
    fn configured(&self, repo: &str) -> bool {
        self.app
            .as_ref()
            .is_none_or(|a| !a.matches(repo) || a.available())
    }
    fn installation(&self) -> Option<&Installation> {
        self.app.as_deref()
    }
    fn probe(&self, repo: &str) {
        if let Ok(cmd) = self.gh(repo) {
            self.budget(repo).probe(cmd);
        }
    }
    fn scan(&self, f: &Flow) -> Result<Scan> {
        let mut scan = Scan::default();
        let mut next = None::<String>;
        let kind = if f.pr() { "pullRequests" } else { "issues" };
        loop {
            let extra = if next.is_none() {
                format!(
                    "labels(first:100){{nodes{{name}} pageInfo{{endCursor hasNextPage}}}} {}",
                    if f.pr() {
                        BASE.replace("CHECKS", CHECKS)
                    } else {
                        String::new()
                    }
                )
            } else {
                String::new()
            };
            let query=format!("query($o:String!,$r:String!,$c:String){{rateLimit{{cost}} repository(owner:$o,name:$r){{viewerPermission {extra}
                list:{kind}(states:OPEN,first:30,after:$c){{pageInfo{{hasNextPage endCursor}} nodes{{{}}}}}}}}}",fields(f.pr(),false));
            let mut d = self.graphql(&f.repo, &query, json!({"c":next}), &mut scan.cost)?;
            if next.is_none() {
                scan.base = branch_checks(&d);
                let mut page = d["labels"].take();
                loop {
                    scan.labels.extend(labels(&page));
                    let Some(c) = cursor(&page)? else {
                        break;
                    };
                    page=self.graphql(&f.repo,"query($o:String!,$r:String!,$c:String!){rateLimit{cost} repository(owner:$o,name:$r){labels(first:100,after:$c){nodes{name} pageInfo{endCursor hasNextPage}}}}",
                        json!({"c":c}),&mut scan.cost)?["labels"].take();
                }
            }
            for n in d["list"]["nodes"].as_array().context("Missing item list")? {
                scan.items.push(self.parse(f, n, &d["viewerPermission"])?);
            }
            let c = cursor(&d["list"])?;
            if c.is_none() {
                break;
            }
            ensure!(c != next, "Repeated GitHub page");
            next = c;
        }
        Ok(scan)
    }
    fn one(&self, f: &Flow, n: i64) -> Result<Current> {
        let base = if f.pr() && f.then.merge == "auto" {
            BASE.replace("CHECKS", CHECKS)
        } else {
            String::new()
        };
        let kind = if f.pr() { "pullRequest" } else { "issue" };
        let query = format!(
            "query($o:String!,$r:String!,$n:Int!){{repository(owner:$o,name:$r){{viewerPermission {base} one:{kind}(number:$n){{{}}}}}}}",
            fields(f.pr(), true)
        );
        let d = self.graphql(&f.repo, &query, json!({"n":n}), &mut 0)?;
        let item = if d["one"]["state"] == "OPEN" {
            Some(self.parse(f, &d["one"], &d["viewerPermission"])?)
        } else {
            None
        };
        let base_red =
            (!base.is_empty()).then(|| branch_checks(&d).iter().any(|c| c.state == "fail"));
        Ok(Current { item, base_red })
    }
    fn merge(&self, i: &Item, method: &str) -> Result<()> {
        let path = format!("repos/{}/pulls/{}/merge", i.repo, i.number);
        let v = self.api(
            &i.repo,
            "PUT",
            &path,
            Some(json!({"sha":i.head,"merge_method":method})),
        )?;
        ensure!(v["merged"] == true, "GitHub did not confirm the merge");
        Ok(())
    }
    fn comment(&self, i: &Item, text: &str) -> Result<()> {
        self.api(
            &i.repo,
            "POST",
            &format!("repos/{}/pulls/{}/reviews", i.repo, i.number),
            Some(json!({"commit_id":i.head,"event":"COMMENT","body":text})),
        )?;
        Ok(())
    }
    fn open_pr(&self, f: &Flow, branch: &str, title: &str, body: &str) -> Result<Pull> {
        let owner = f
            .push_repo
            .split_once('/')
            .context("Missing push repository")?
            .0;
        let head = format!("{owner}:{branch}");
        let path = format!("repos/{}/pulls", f.repo);
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("state", "open")
            .append_pair("head", &head)
            .finish();
        let list = self.api(&f.repo, "GET", &format!("{path}?{query}"), None)?;
        let v = if let Some(existing) = list
            .as_array()
            .context("Invalid pull request list")?
            .first()
        {
            ensure!(
                existing["base"]["ref"] == f.base,
                "A pull request already targets a different branch"
            );
            existing.clone()
        } else {
            self.api(&f.repo,"POST",&path,Some(json!({"title":title,"body":body,"head":head,"base":f.base,"draft":f.then.draft})))?
        };
        Ok(Pull {
            number: v["number"].as_i64().context("Missing PR number")?,
            url: required(&v, "html_url")?,
        })
    }
    fn log(&self, repo: &str, job: i64) -> Result<String> {
        let path = format!("repos/{repo}/actions/jobs/{job}/logs");
        let raw = self
            .budget(repo)
            .request(Pool::Rest, || self.gh(repo), &[&path], "", 60)?;
        let clean = Regex::new(r"(?m)^\x{feff}?\d{4}-\d\d-\d\dT[\d:.]+Z |\x1b\[[\d;]*m")?
            .replace_all(&raw, "");
        Ok(clean
            .chars()
            .rev()
            .take(14000)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect())
    }
    fn repositories(&self, repo: &str) -> Result<Vec<String>> {
        let owner = repo.split_once('/').context("Invalid repository")?.0;
        let result = self.api(
            repo,
            "GET",
            &format!("users/{owner}/repos?per_page=100&sort=updated"),
            None,
        )?;
        Ok(result
            .as_array()
            .context("Missing repository list")?
            .iter()
            .filter(|r| r["archived"] != true && r["disabled"] != true)
            .filter_map(|r| {
                r["full_name"]
                    .as_str()
                    .filter(|n| valid_repo(n))
                    .map(str::to_owned)
            })
            .collect())
    }
    fn repo_info(&self, repo: &str) -> Result<Repo> {
        ensure!(valid_repo(repo), "Enter the repository as owner/repo");
        let r = self.api(repo, "GET", &format!("repos/{repo}"), None)?;
        let name = required(&r, "full_name")?;
        let base = required(&r, "default_branch")?;
        ensure!(
            valid_repo(&name) && valid_branch(&base) && self.is_app(repo) == self.is_app(&name),
            "Check repository name and GitHub App scope"
        );
        let mut push_repo = name.clone();
        if r["permissions"]["push"] != true && !self.is_app(repo) {
            let me = required(&self.api("", "GET", "user", None)?, "login")?;
            let fork = format!("{me}/{}", required(&r, "name")?);
            match self.api(&fork, "GET", &format!("repos/{fork}"), None) {
                Ok(v) if v["parent"]["full_name"] == name || v["source"]["full_name"] == name => {
                    push_repo = required(&v, "full_name")?
                }
                Err(e) if e.is::<crate::Fault>() => return Err(e),
                _ => {}
            }
        }
        let method = if r["allow_squash_merge"] == true {
            "squash"
        } else if r["allow_merge_commit"] == true {
            "merge"
        } else {
            "rebase"
        };
        Ok(Repo {
            name,
            method: method.into(),
            base,
            push_repo,
        })
    }
    fn has_file(&self, repo: &str, path: &str) -> Result<bool> {
        let mut u = url::Url::parse(&format!("https://api.github.com/repos/{repo}/contents"))?;
        u.path_segments_mut().unwrap().extend(path.split('/'));
        match self.budget(repo).request(
            Pool::Rest,
            || self.gh(repo),
            &[u.path(), "--silent"],
            "",
            30,
        ) {
            Ok(_) => Ok(true),
            Err(e) if e.to_string().contains("404") => Ok(false),
            Err(e) => Err(e),
        }
    }
    fn identity(&self) -> Result<Identity> {
        let cfg = |field: &str| -> Result<String> {
            Ok(exec(
                self.tools
                    .command("git")?
                    .args(["config", "--global", field]),
                "",
                10,
            )?
            .trim()
            .into())
        };
        if let (Ok(name), Ok(email)) = (cfg("user.name"), cfg("user.email"))
            && !name.is_empty()
            && !email.is_empty()
        {
            return Ok(Identity { name, email });
        }
        let user = self.api("", "GET", "user", None)?;
        let login = required(&user, "login")?;
        Ok(Identity {
            name: user["name"].as_str().unwrap_or(&login).into(),
            email: format!(
                "{}+{login}@users.noreply.github.com",
                user["id"].as_i64().context("GitHub user ID missing")?
            ),
        })
    }
}

pub fn filter_options(items: &[Item], base: &[Check], labels: &[String]) -> Value {
    let mut ls: BTreeSet<_> = labels.iter().collect();
    let mut authors = BTreeSet::new();
    let mut bots = BTreeSet::new();
    let mut checks = BTreeSet::new();
    for i in items {
        ls.extend(i.labels.iter());
        if !i.author.is_empty() {
            authors.insert(&i.author);
        }
        bots.extend(i.review_bots.iter());
    }
    for c in base.iter().chain(items.iter().flat_map(|i| &i.checks)) {
        if c.name != "more than 100 checks" && !c.name.is_empty() {
            checks.insert(&c.name);
        }
    }
    json!({"labels":ls,"authors":authors,"bots":bots,"checks":checks})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn latest_checks_and_overflow() {
        let run = |at: &str, result: &str| json!({"__typename":"CheckRun","name":"build","status":"COMPLETED","startedAt":at,"conclusion":result});
        let v =
            json!({"contexts":{"totalCount":101,"nodes":[run("2","SUCCESS"),run("1","FAILURE")]}});
        let c = check_list(&v);
        assert_eq!(c[0].state, "ok");
        assert_eq!(crate::decide::ci_state(&c, &["build".into()]).0, "pending");
    }
    #[test]
    fn only_selected_bots_on_this_head_qualify() -> Result<()> {
        let mut f = Flow::new("f", Source::Prs, "o/r");
        f.review.bots.push("example".into());
        let mut n = json!({"headRefOid":"current","title":"Update","number":1,"baseRefName":"main","files":{"totalCount":1,"nodes":[{"path":"tools/install.sh"}]},
            "headRepository":{"viewerPermission":"READ","nameWithOwner":"x/r"},"maintainerCanModify":true,
            "latestOpinionatedReviews":{"nodes":[{"author":{"__typename":"Bot","login":"Example"},"commit":{"oid":"current"},"state":"APPROVED"}]},
            "reviewThreads":{"nodes":[{"id":"a","comments":{"nodes":[{"author":{"login":"other","__typename":"Bot"}}]}}]}});
        let i = to_pr(&f, &n, "WRITE", true)?;
        assert_eq!(i.bot, "approved");
        assert!(i.can_push && i.sensitive);
        assert_eq!(i.human_threads.len(), 1);
        assert_eq!(i.review_bots, ["example", "other"]);
        n["latestOpinionatedReviews"]["nodes"][0]["commit"]["oid"] = json!("old");
        let i = to_pr(&f, &n, "MAINTAIN", false)?;
        assert_eq!(i.bot, "none");
        assert!(!i.can_push);
        n["latestOpinionatedReviews"]["nodes"][0]["commit"]["oid"] = json!("current");
        n["latestOpinionatedReviews"]["nodes"][0]["author"]["__typename"] = json!("User");
        assert_eq!(to_pr(&f, &n, "READ", true)?.bot, "none");
        Ok(())
    }
    #[test]
    fn assignment_is_revision_specific() {
        let f = Flow::new("f", Source::Issues, "o/r");
        let mut t = Task {
            number: 1,
            title: "Do it".into(),
            body: "One".into(),
            created: 0,
        };
        let first = work_item(&f, &t);
        t.body = "Two".into();
        assert_ne!(first.head, work_item(&f, &t).head);
        assert!(first.head.starts_with("new:"));
    }
}
