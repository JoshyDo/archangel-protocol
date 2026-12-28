import { test } from "node:test";
import assert from "node:assert/strict";
import { renderer } from "./ui.mjs";

test("A patch keeps mode changes and content resembling Git headers", () => {
  const patch = [
    "diff --git a/start b/start", "old mode 100644", "new mode 100755",
    "--- a/start", "+++ b/start", "@@ -1 +1 @@", "--- old", "+++ <new>",
    "diff --git a/empty b/empty", "deleted file mode 100644",
  ];
  const html = renderer("diffHtml")(patch.join("\n"));
  for (const line of patch) assert.ok(html.includes(line.replace("<new>", "&lt;new&gt;")), line);
  assert.match(html, /class="del">--- old/);
  assert.match(html, /class="add">\+\+\+ &lt;new&gt;/);
  assert.doesNotMatch(html, /<new>/);
});

test("Rapidly reopening a patch only fetches it once, and a failed fetch can be retried", async () => {
  const pending = Promise.withResolvers();
  let requests = 0;
  const window = { __TAURI__: { core: { invoke: () => ++requests === 1 ? pending.promise : "+retry" } } };
  const showPatch = renderer('detail = { item: { flow: "a", number: 2 } }; showPatch', { window });
  const el = { dataset: { patch: "9" }, insertAdjacentHTML(_, html) { this.html = html; } };
  const first = showPatch(el);
  await showPatch(el);
  assert.equal(requests, 1);
  pending.reject("offline");
  await assert.rejects(first, /offline/);
  await showPatch(el);
  assert.equal(requests, 2);
  assert.match(el.html, /\+retry/);
});
