import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";

// Use the desktop script order, without starting the window's event loop.
const ui = (file) => readFileSync(new URL(`../ui/${file}`, import.meta.url), "utf8");
const scripts = [...ui("index.html").matchAll(/<script src="([^"]+)"/g)]
  .map(([, file]) => file).filter((file) => file !== "events.js").map(ui).join("\n");

export function renderer(code, context = {}) {
  return runInNewContext(`${scripts}\n${code}`, { ResizeObserver: class {}, structuredClone, ...context });
}
