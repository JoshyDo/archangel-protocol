"use strict";
// Draw the current workflow and animate changes between scheduler ticks.

function dashboardChip(p) {
  const label = `#${p.number} · ${p.title} · ${p.run?.step || p.reason}`;
  const attrs = `class="ticket num ${p.run ? "working" : ""}" data-ticket="${p.number}" title="${esc(label)}" aria-label="${esc(label)}"`;
  return p.url ? `<a ${attrs} href="${esc(p.url)}" target="_blank" rel="noreferrer">#${p.number}</a>`
    : `<button ${attrs} data-item="${p.number}">#${p.number}</button>`;
}
function dashboardNode(n, selected) {
  const count = n.items.length, active = n.items.some((p) => p.run);
  return `<section class="station ${active ? "working" : ""}" data-station="${n.id}" style="grid-area:${n.row + 1}/${n.col + 1};--tone:var(--${n.color})">
    <button class="station-head" data-node="${n.id}" aria-expanded="${selected}" title="${esc(n.name)} · Show all">
      <span class="row sp"><span class="station-icon">${I(n.icon)}</span><b class="num">${count}</b></span>
      <strong class="cut">${esc(n.name)}</strong></button>
    <div class="tickets">${each(n.items.slice(0, count > 4 ? 3 : 4), dashboardChip)}
      ${when(count > 4, () => `<button class="ticket more" data-node="${n.id}" data-more aria-label="${count - 3} more in ${esc(n.name)}">+${count - 3}</button>`)}
    </div></section>`;
}

// Connect card edges even after resizing.
function wirePath(a, b, type) {
  const x = a.offsetLeft + a.offsetWidth / 2, y = a.offsetTop + a.offsetHeight / 2;
  const end = b.offsetLeft + b.offsetWidth / 2, bottom = a.offsetTop + a.offsetHeight;
  if (type === "right") return `M${a.offsetLeft + a.offsetWidth} ${y} H${b.offsetLeft - 5}`;
  if (type === "up") return `M${x} ${a.offsetTop} V${b.offsetTop + b.offsetHeight + 5}`;
  if (type === "bot") return `M${x} ${a.offsetTop} v-16 q0 -12 12 -12 H${end - 12} q12 0 12 12 V${b.offsetTop - 5}`;
  if (type === "back") return `M${x} ${bottom} v16 q0 12 -12 12 H25 q-12 0 -12 -12 V${b.offsetTop + b.offsetHeight / 2 + 12} q0 -12 12 -12 H${b.offsetLeft - 5}`;
  const mid = (bottom + b.offsetTop) / 2;
  return `M${x} ${bottom} C${x} ${mid + 16} ${end} ${mid - 16} ${end} ${b.offsetTop - 5}`;
}
function drawWires() {
  const graph = $("graph");
  if (!graph) return;
  const station = (id) => graph.querySelector(`[data-station="${id}"]`);
  const paths = each(graph.model.links, ([from, to, type]) => {
    const a = station(from), b = station(to);
    const label = when(type === "bot", () => `<text x="${(a.offsetLeft + a.offsetWidth + b.offsetLeft) / 2}" y="${a.offsetTop - 34}">Bot approval</text>`);
    return `<path data-link="${from}-${to}" class="${type}" d="${wirePath(a, b, type)}" marker-end="url(#arrowhead)"/>${label}`;
  });
  put($("wires"), `<defs><marker id="arrowhead" markerWidth="6" markerHeight="6" refX="5" refY="3" orient="auto"><path d="M1 1L5 3 1 5"/></marker></defs>${paths}`);
}
const dashboardSize = new ResizeObserver(drawWires);

function selectNode(id) {
  const graph = $("graph");
  graph.selected = graph.selected === id ? null : id;
  render();
  if (graph.selected) {
    $("nodeList").querySelector(".list")?.scrollTo(0, 0);
    $("nodeList").scrollIntoView({ block: "nearest" });
  }
}
function nodeList(n) {
  if (!n) return "";
  const rows = each(n.items, (p) => p.url ? doneRow(p) : itemRow(p, `<span class="sm cut">${esc(p.run?.step || p.reason)}</span>`));
  const title = n.id === "done" && n.name === WORDS.true.done ? WORDS.true.last : n.name;
  return `<div class="row sp"><h2>${esc(title)} · ${n.items.length}</h2><button class="btn round ghost" data-node="${n.id}" aria-label="Close list">${I("x")}</button></div>
    ${card(rows) || '<p class="dim">No items here right now.</p>'}`;
}

function dashboardUsage(f) {
  const repos = targets(f), sum = (key) => repos.reduce((n, x) => n + x.stats[key], 0);
  const { dailyTokens, dailyUsd } = f.flow.limits;
  const card = (label, text, note, used, limit, warn = false) => {
    const ratio = limit ? Math.min(1, used / limit) : 0;
    return `<div class="card pad"><div class="sm dim">${esc(label)}</div><b class="hi num">${esc(text)}</b>
      <div class="track" aria-hidden="true"><i style="width:${ratio * 100}%;background:var(--${warn || ratio >= 1 ? "red" : ratio >= .9 ? "orange" : "green"})"></i></div>
      <div class="sm ${warn ? "hi" : "dim"}">${esc(note)}</div></div>`;
  };
  const pool = (key, name) => {
    const { quota: q, pause } = f.api?.[key] ?? {};
    const reset = q && new Date(q.reset * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    return card(`${name} · ${f.api?.identity ?? "GitHub"}`, q ? `${de(q.remaining)} / ${de(q.limit)} left` : "Unavailable",
      pause || (q ? `Resets at ${reset}` : "Awaiting GitHub data"), q && q.limit - q.remaining, q?.limit, !!pause);
  };
  const tokens = sum("tokensToday"), usd = sum("usdToday"), unknown = sum("unknownToday");
  return pool("graphql", "GraphQL") + pool("core", "REST")
    + card("Tokens today", de(tokens) + (dailyTokens ? ` / ${de(dailyTokens)}` : " · no cap"),
      `${de(sum("runsToday"))} completed runs · ${count(repos.length, "repo", "repos")}`, tokens, dailyTokens)
    + card("Estimated cost today", dollars(usd) + (dailyUsd ? ` / ${dollars(dailyUsd)}` : " · no cap"),
      unknown ? `${unknown} runs without pricing` : "Workflow total", usd, dailyUsd, !!unknown);
}

function dashboard(f) {
  if (!$("graph") || $("graph").dataset.flow !== f.flow.id) {
    dashboardSize.disconnect();
    put($("main"), `<div class="wrap dashboard"><div id="dashHead"></div><section id="dashUsage" aria-label="GitHub quotas and workflow usage"></section><div class="board card">
      <div id="dashState"></div><div class="canvas" tabindex="0" role="region" aria-label="Workflow diagram">
        <div id="graph" data-flow="${esc(f.flow.id)}"><svg id="wires" aria-hidden="true"></svg><div id="stations"></div></div>
      </div></div><div id="nodeList"></div></div>`);
    dashboardSize.observe($("graph"));
  }
  put($("dashHead"), head(f));
  put($("dashUsage"), dashboardUsage(f));
  put($("dashState"), `<div class="row wrapf sm">${dot(f.status.level)}<span class="grow">${esc(f.status.text)}</span>
    ${when(f.baseRed, () => '<span class="tag warn">Default branch CI failed</span>')}
    ${when(f.running.length, () => `<span class="row">${dot("ok")}Active agent</span>`)}<span class="dim">Select a step for the list · Select a number for details</span></div>`);
  const graph = $("graph"), before = graph.model, model = dashboardModel(f, before);
  graph.model = model;
  graph.style.setProperty("--cols", model.cols);
  const html = each([...model.nodes.values()], (n) => dashboardNode(n, graph.selected === n.id));
  if ($("stations")._h !== html) updateStations(html, before, model);
  else if (routesChanged(before, model)) drawWires();
  put($("nodeList"), nodeList(model.nodes.get(graph.selected)));
}

function updateStations(html, before, model) {
  const stations = $("stations");
  const previous = new Map(), rect = $("graph").getBoundingClientRect();
  for (const el of stations.querySelectorAll("[data-ticket]")) {
    previous.set(+el.dataset.ticket, { start: ticketCenter(el, rect), trip: el.trip });
  }
  put(stations, html);
  drawWires();
  if (!before || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  animateTickets(stations, previous, before, model);
}
function ticketCenter(el, rect) {
  const r = el.getBoundingClientRect();
  return `${r.left + r.width / 2 - rect.left} ${r.top + r.height / 2 - rect.top}`;
}

function animateTickets(stations, previous, before, model) {
  const graph = $("graph"), rect = graph.getBoundingClientRect();
  const lanes = new Map();
  for (const el of stations.querySelectorAll("[data-ticket]")) {
    const number = +el.dataset.ticket, from = before.placed.get(number), to = model.placed.get(number);
    if (!from) continue;
    const old = previous.get(number);
    // A state update can replace cards mid-animation.
    const trip = from === to ? old?.trip : null;
    if (from === to && !trip) continue;
    const source = stations.querySelector(`[data-station="${from}"]`);
    const route = trip?.route ?? ticketRoute(model.links, from, to);
    const wires = routeWires(graph, route);
    if (!source || !wires) {
      el.animate([{ opacity: 0 }, { opacity: 1 }], 500);
      continue;
    }
    const start = trip?.start ?? old?.start ?? ticketCenter(source, rect);
    const delay = trip?.delay ?? laneDelay(lanes, route[0]);
    const path = wires.map((w) => w.getAttribute("d").replace(/^M/, "L")).join(" ");
    const duration = Math.min(5600, 1700 + wires.reduce((sum, w) => sum + w.getTotalLength(), 0) * 3);
    moveTicket(el, { route, start, delay }, `M${start} ${path} L${ticketCenter(el, rect)}`, duration, trip?.animation.currentTime);
  }
}
function routeWires(graph, route) {
  const wires = route.map((id) => graph.querySelector(`[data-link="${id}"]`));
  return wires.length && !wires.includes(null) ? wires : null;
}
function laneDelay(lanes, link) {
  const lane = lanes.get(link) ?? 0;
  lanes.set(link, lane + 1);
  return lane * 420;
}

function moveTicket(el, trip, path, duration, elapsed) {
  const curve = document.createElementNS("http://www.w3.org/2000/svg", "path");
  curve.setAttribute("d", path);
  const length = curve.getTotalLength(), end = curve.getPointAtLength(length);
  const steps = Math.ceil(length / 4) || 1;
  const frames = Array.from({ length: steps + 1 }, (_, i) => {
    const p = curve.getPointAtLength(length * i / steps);
    return { transform: `translate(${p.x - end.x}px, ${p.y - end.y}px)`, zIndex: 2 };
  });
  const animation = el.animate(frames, { duration, delay: trip.delay, fill: "backwards", easing: "cubic-bezier(.32,0,.68,1)" });
  if (elapsed) animation.currentTime = elapsed;
  el.trip = { ...trip, animation };
  animation.onfinish = () => { delete el.trip; };
}
