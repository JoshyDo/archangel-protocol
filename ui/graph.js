"use strict";
// Derive station layout, ticket placement and routes from one workflow snapshot.
function dashboardLayout(flow) {
  const pr = flow.source === "prs", { steps } = flow, words = WORDS[pr];
  const cols = Math.max(6, steps.length + 4), nodes = new Map();
  function node(id, col, row, icon, name, color = "blue") {
    nodes.set(id, { id, col, row, icon, name, color, items: [] });
    return id;
  }
  const queue = node("queue", +pr, 0, "list", "Queue");
  const first = pr ? node("ci", 0, 0, "pulse", "CI running") : node("build", 1, 0, "wrench", "Build");
  const reviews = steps.map((s, i) => node(`step${i}`, i + 2, 0, "eye", s.name, "purple"));
  const ready = node("ready", cols - 2, 0, pr ? "prs" : "send", words.end, "green");
  node("done", cols - 1, 0, "check", words.done, "green");
  node("wait", 0, 1, "clock", "Waiting", "dim");
  node("human", 1, 1, "issues", "Needs you", "red");
  node("findings", 2, 1, "filter", "Findings", "orange");
  node("fix", 3, 1, "wrench", "Fix", "orange");
  if (pr) node("patch", 4, 1, "send", "Push", "orange");
  const chain = [...(pr ? [first, queue] : [queue, first]), ...reviews, ready, "done"];
  return { cols, nodes, links: dashboardLinks(chain, reviews, pr, flow.review) };
}
function dashboardLinks(chain, reviews, pr, review) {
  const links = [];
  chain.slice(1).forEach((id, i) => links.push([chain[i], id, "right"]));
  links.push(["wait", chain[0], "up"], [chain[1], "human", "down"], ["findings", "fix", "right"]);
  for (const id of reviews) links.push([id, "findings", "down"]);
  if (pr) links.push(["fix", "patch", "right"]);
  links.push([pr ? "patch" : "fix", chain[0], "back"]);
  if (pr && reviews.length && review.useBot && review.bots.length) links.push(["queue", "ready", "bot"]);
  return links;
}

// Bot approval can change the graph without changing any station.
const routesChanged = (before, model) => JSON.stringify(before?.links) !== JSON.stringify(model.links);

function dashboardModel(f, before) {
  const { cols, nodes, links } = dashboardLayout(f.flow), pr = f.flow.source === "prs";
  const runs = new Map(f.running.map((r) => [r.number, r]));
  const review = new Map(f.flow.steps.map((s, i) => [s.name, `step${i}`]));
  const placed = new Map();
  for (const item of f.items) {
    const run = runs.get(item.number);
    const id = dashboardStage(item, run, review, pr);
    const target = nodes.get(id) ?? nodes.get("wait");
    target.items.push({ ...item, run });
    placed.set(item.number, target.id);
  }
  for (const m of f.done) {
    if (placed.has(m.number)) continue;
    nodes.get("done").items.push({ ...m, stage: "done", reason: WORDS[pr].done });
    placed.set(m.number, "done");
  }
  for (const n of nodes.values()) sortTickets(n, before);
  return { cols, nodes, links, placed };
}

function dashboardStage(item, run, review, pr) {
  const pass = run?.pass ?? item.reason;
  if (run || item.stage === "review" || item.stage === "build") {
    if (pass === "Fix") return "fix";
    return review.get(pass) ?? "build";
  }
  const next = review.get(item.nextReview);
  return pr && next === "step0" ? "queue" : next ?? item.stage;
}

// Keep new arrivals visible in full nodes.
function sortTickets(n, before) {
  const old = before?.nodes.get(n.id)?.items ?? [];
  const order = new Map(old.map((p, i) => [p.number, i]));
  const priority = (p) => p.run ? -2 : order.get(p.number) ?? -1;
  n.items.sort((a, b) => priority(a) - priority(b));
}

// One tick may span several transitions. Only pushes and fixes lead back.
function ticketRoute(links, from, to) {
  const routes = new Map([[from, []]]);
  for (const [at, path] of routes) {
    if (at === to) return path;
    for (const [a, b, type] of links) {
      if (a !== at || routes.has(b) || (type === "back" && at !== from)) continue;
      routes.set(b, [...path, `${a}-${b}`]);
    }
  }
  return [];
}
