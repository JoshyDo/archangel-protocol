"use strict";
// Shared HTML and display formatting.
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
/** Generate HTML only when the condition holds. */
const when = (cond, html) => (cond ? html() : "");
const each = (list, html) => list.map(html).join("");
const P = {
  pulse: "M3 12h4l3-8 4 16 3-8h4", home: "M3 11l9-8 9 8M5 9.5V20a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V9.5", plus: "M12 5v14M5 12h14", play: "M7 4l13 8-13 8z", stop: "M6 6h12v12H6z",
  gear: "M4 7h9M17 7h3M4 17h3M11 17h9M15 4.5v5M9 14.5v5", list: "M8 6h13M8 12h13M8 18h13M3 6h.01M3 12h.01M3 18h.01", flow: "M4 3h6v6H4zM14 15h6v6h-6zM7 9v6a3 3 0 0 0 3 3h4", clock: "M12 7v5l3 2M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18", check: "M5 13l4 4L19 7",
  x: "M6 6l12 12M18 6L6 18", chev: "M6 9l6 6 6-6", arrow: "M5 12h14M13 6l6 6-6 6", filter: "M4 5h16l-6 8v6l-4-2v-4z", eye: "M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6", book: "M4 5a2 2 0 0 1 2-2h14v15H6a2 2 0 0 0-2 2zM4 20a2 2 0 0 0 2 1h14",
  gauge: "M12 14l4-5M4 18a9 9 0 1 1 16 0", refresh: "M20 11a8 8 0 0 0-14.5-4L3 9M3 4v5h5M4 13a8 8 0 0 0 14.5 4L21 15M21 20v-5h-5", box: "M3 8l9-5 9 5v8l-9 5-9-5zM3 8l9 5 9-5M12 13v8", trash: "M4 7h16M9 7V4h6v3M6 7l1 14h10l1-14",
  prs: "M6 8v8M6 3a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5M6 16a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5M18 16a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5M18 16V9a3 3 0 0 0-3-3h-3M14 3l-3 3 3 3", issues: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18M12 8v5M12 16h.01", tasks: "M10 6h11M10 12h11M10 18h11M3 6l1.500 1.500L7 5M3 12l1.500 1.500L7 11M3 18l1.500 1.500L7 17",
  send: "M21 3L10 14M21 3l-7 18-4-7-7-4z", out: "M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5", wrench: "M14.500 6.500a4.500 4.500 0 0 1 6-2l-3 3 .5 2 2 .5 3-3a4.500 4.500 0 0 1-6.500 5.500L9 20a2.100 2.100 0 0 1-3-3l7.500-7.500a4.500 4.500 0 0 1 1-3", edit: "M4 20h4L19 9l-4-4L4 16zM13 7l4 4", skip: "M5 5l9 7-9 7zM19 5v14",
};
const I = (n) => `<svg viewBox="0 0 24 24" aria-hidden="true"><path d="${P[n]}"/></svg>`;
const HUES = [150, 262, 24, 205, 330, 45, 185, 290];
const ico = (f, c = "") => { let h = 0; for (const x of f.repo + f.source) h = (h * 31 + x.charCodeAt(0)) >>> 0; h = HUES[h % HUES.length]; return `<span class="ico ${c}" style="background:linear-gradient(145deg,hsl(${h} 70% 48%),hsl(${h + 25} 75% 30%))" aria-hidden="true">${I(f.source)}</span>`; };
const de = (n) => n.toLocaleString("en-US");
const nf = (n) => n >= 1e6 ? (n / 1e6).toLocaleString("en-US", { maximumFractionDigits: 1 }) + " M" : n >= 1e4 ? Math.round(n / 1e3) + " K" : de(n);
function dur(ms) {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s} s`;
  if (s < 3600) return `${Math.floor(s / 60)} min${s < 600 ? ` ${s % 60} s` : ""}`;
  if (s < 86400) return `${Math.floor(s / 3600)} h`;
  return `${Math.floor(s / 86400)} d`;
}
const ago = (t) => t ? `${dur(S.now - t)} ago` : "never";
const NOUN = { prs: ["PR", "PRs"], issues: ["Issue", "Issues"], tasks: ["Task", "Tasks"] };

const count = (n, one, many) => `${n} ${n === 1 ? one : many}`;
const facts = (...all) => all.filter(Boolean).map(esc).join(" · ");

const dollars = (v) => v == null ? "Cost unknown" : "≈ " + v.toLocaleString("en-US", { style: "currency", currency: "USD", maximumFractionDigits: 4 });
const usage = (r) => `${nf(r.tokens)} Tokens · ${dollars(r.usd)}${r.savedBytes ? ` · ${de(r.savedBytes)} B saved` : ""}`;
const dot = (level) => `<span class="dot ${level}"></span>`;
const banner = (level, text) => `<div class="banner ${level}">${dot(level)}${text}</div>`;
const empty = (icon, title, text = "") => `<div class="empty">${I(icon)}<h2>${title}</h2>${text}</div>`;
