import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import { join } from "node:path";
import { installFakeDom } from "./support/fake-dom.mjs";

installFakeDom();
const load = (module) => import(pathToFileURL(join(process.argv[2] || join(process.cwd(), "assets/console"), "js", module)));
const { api } = await load("core/api.js");
const { el } = await load("core/dom.js");
const main = el("main");
document.body.append(main);
const button = (label, root = main) => {
  const result = root.all("button").find((item) => item.textContent === label);
  assert.ok(result, `Missing button: ${label}`);
  return result;
};
const flush = () => new Promise((resolve) => setImmediate(resolve));

const { renderImports } = await load("pages/imports/index.js");
const calls = [];
globalThis.fetch = async (path, init) => {
  calls.push([path, init.method, init.body && JSON.parse(init.body)]);
  return { ok: true, text: async () => "{}" };
};
await api.runImport({ source_kind: "claude", path: "/local/session.jsonl" });
await api.collectChildSessions("a/b", {});
await api.collectHostSessions({ source_kind: "all" });
assert.deepEqual(calls, [
  ["/admin/imports/run", "POST", { source_kind: "claude", path: "/local/session.jsonl" }],
  ["/admin/children/a%2Fb/collect", "POST", {}],
  ["/admin/imports/collect", "POST", { source_kind: "all" }],
]);
api.children = async () => ({ children: [{ name: "online", connected: true }, { name: "offline", connected: false }] });
await renderImports(main);
assert.doesNotMatch(main.textContent, /offline/);
const selects = main.all("select");
const options = (node) => node.children.map((item) => item.textContent);
assert.deepEqual(selects[0].children.map((node) => node.value), ["all", "claude", "codex", "cursor", "cursor-editor", "grok"]);
assert.deepEqual(options(selects[0]), ["All sources", "Claude Code", "Codex", "Cursor", "Cursor (editor)", "Grok"]);
assert.deepEqual(options(selects[1]), ["All time", "Last 7 days", "Last 30 days", "Last 90 days"]);
assert.deepEqual(selects[2].children.map((node) => node.value), ["claude", "codex", "cursor", "grok"]);
assert.match(main.textContent, /~\/\.claude\/projects, ~\/\.codex\/sessions, ~\/\.cursor\/chats, ~\/\.grok\/sessions and the Cursor editor\x27s state\.vscdb/);
assert.match(main.textContent, /A session file, or a folder to import every session in it/);
assert.match(main.textContent, /~\/\.cursor\/chats, ~\/\.grok\/sessions/);

// Collect: the loop repeats the same body until nothing is left.
const pages = [
  { imported: 5, duplicates: 1, skipped_own: 0, files_processed: 100, files_unchanged: 0, files_remaining: 150, errors: [] },
  { imported: 3, duplicates: 0, skipped_own: 2, files_processed: 100, files_unchanged: 0, files_remaining: 50, errors: [{ source: "codex", file: "~/.codex/sessions/<bad>.jsonl", message: "could not be read" }] },
  { imported: 1, duplicates: 0, skipped_own: 0, files_processed: 50, files_unchanged: 4, files_remaining: 0, errors: [] },
];
const bodies = [];
api.collectHostSessions = async (body) => {
  bodies.push(body);
  return pages[bodies.length - 1];
};
selects[0].value = "codex";
selects[1].value = "7";
await button("Collect").fire("click");
assert.equal(bodies.length, 3);
assert.deepEqual(bodies[0], bodies[2]);
assert.equal(bodies[0].source_kind, "codex");
assert.match(bodies[0].since, /^\d{4}-\d{2}-\d{2}T/);
assert.match(main.textContent, /Imported 9 turns from 250 files\. 1 was already imported\. 2 belonged to Kotoyose's own runs\. 1 file could not be read\./);
assert.match(main.textContent, /~\/\.codex\/sessions\/<bad>\.jsonl — could not be read/);
assert.match(main.textContent, /Raw response/);
assert.match(main.textContent, /Open Executions/);
assert.equal(button("Collect").disabled, false);
assert.equal(selects[0].disabled, false);
assert.equal(main.all("unsafe").length, 0);

// While a run is in progress the button is Stop and the controls are locked; Stop ends the loop after this page.
let release;
let stopPages = 0;
api.collectHostSessions = () => { stopPages += 1; return new Promise((resolve) => { release = () => resolve({ imported: 2, files_processed: 100, files_remaining: 400, errors: [] }); }); };
const started = button("Collect").fire("click");
await flush();
assert.equal(button("Stop").disabled, false);
assert.equal(selects[0].disabled, true);
assert.equal(selects[1].disabled, true);
await button("Stop").fire("click");
release();
await started;
await flush();
assert.equal(stopPages, 1, "Stop does not start another page");
assert.match(main.textContent, /Stopped\. Imported 2 turns from 100 files\./);
assert.equal(button("Collect").disabled, false);

// A page with no processed files ends the loop even if the server still reports files left.
let stuck = 0;
api.collectHostSessions = async () => { stuck += 1; return { imported: 0, files_processed: 0, files_remaining: 9, errors: [] }; };
await button("Collect").fire("click");
assert.equal(stuck, 1);
assert.equal(button("Collect").disabled, false);

// Pages that keep failing leave the same count behind: the loop stops instead of running to the page limit.
let failing = 0;
api.collectHostSessions = async () => { failing += 1; return { imported: 0, files_processed: 3, files_remaining: 7, errors: [{ source: "cursor-editor", file: "~/state.vscdb#a", message: "could not be read" }] }; };
await button("Collect").fire("click");
assert.equal(failing, 2);
assert.match(main.textContent, /Files that could not be read \(1\)/);

// The loop gives up after the page limit and says so.
let endless = 0;
api.collectHostSessions = async () => { endless += 1; return { imported: 0, files_processed: 1, files_remaining: 1000 - endless, errors: [], scan_errors: [{ source: "codex", file: "~/.codex/sessions", message: "could not be scanned" }] }; };
await button("Collect").fire("click");
assert.equal(endless, 200);
assert.match(main.textContent, /Stopped after 200 pages\. Run Collect again to continue\./);
assert.match(main.textContent, /1 folder could not be scanned\./);
assert.match(main.textContent, /Folders that could not be scanned \(1\)/);

// Stop pressed during page 200 reads as a stop, not as the page limit.
let atLimit = 0;
let finishPage;
api.collectHostSessions = () => {
  atLimit += 1;
  if (atLimit < 200) return Promise.resolve({ imported: 0, files_processed: 1, files_remaining: 1000 - atLimit, errors: [] });
  return new Promise((resolve) => { finishPage = () => resolve({ imported: 0, files_processed: 1, files_remaining: 1000 - atLimit, errors: [] }); });
};
const limitRun = button("Collect").fire("click");
while (!finishPage) await flush();
await button("Stop").fire("click");
finishPage();
await limitRun;
assert.equal(atLimit, 200);
assert.match(main.textContent, /Stopped\./);
assert.doesNotMatch(main.textContent, /Stopped after 200 pages/);

// A 409 shows the busy message; an error mid-loop keeps the totals so far.
const busy = Object.assign(new Error("ignored"), { status: 409 });
api.collectHostSessions = async () => { throw busy; };
await button("Collect").fire("click");
assert.match(main.textContent, /Another collection is already running\./);
let page = 0;
api.collectHostSessions = async () => {
  page += 1;
  if (page === 1) return { imported: 4, files_processed: 100, files_remaining: 100, errors: [] };
  throw new Error("storage error");
};
await button("Collect").fire("click");
assert.match(main.textContent, /Imported 4 turns from 100 files\./);
assert.match(main.textContent, /storage error/);

// Leaving the page stops the loop: nothing is requested or written afterwards.
const lifecycle = el("main");
document.body.append(lifecycle);
await renderImports(lifecycle);
let rounds = 0;
let leave;
api.collectHostSessions = () => { rounds += 1; return new Promise((resolve) => { leave = () => resolve({ imported: 1, files_processed: 1, files_remaining: 5, errors: [] }); }); };
const running = button("Collect", lifecycle).fire("click");
await flush();
const before = lifecycle.textContent;
lifecycle.remove();
leave();
await running;
await flush();
assert.equal(rounds, 1, "no further page after the page was left");
assert.equal(lifecycle.textContent, before, "no DOM writes after the page was left");

// Path import: a folder reports duplicates too.
const path = main.all("input")[0];
path.value = "/local/<unsafe>";
const payloads = [];
api.runImport = async (body) => { payloads.push(body); return { imported: 7, duplicates: 3, by_tool: 4, files_processed: 2 }; };
await main.all("form")[0].fire("submit", { preventDefault() {} });
assert.deepEqual(payloads, [{ path: "/local/<unsafe>", source_kind: "claude" }]);
assert.match(main.textContent, /Imported 7 turns from Claude Code\. 3 already imported\. 4 were started by tools and filed under Automated in Chat\./);
assert.equal(main.all("unsafe").length, 0);
api.runImport = async () => { throw new Error("import failed"); };
await main.all("form")[0].fire("submit", { preventDefault() {} });
assert.match(main.textContent, /import failed/);
const collected = [];
api.collectChildSessions = async (name, body) => { collected.push([name, body]); return { imported: 2 }; };
await button("Collect", main.all("section").find((item) => /Connected children/.test(item.textContent))).fire("click");
assert.deepEqual(collected, [["online", {}]]);
assert.match(main.textContent, /Imported 2 turns\./);
// The live line shows while a child pages, then clears when the run ends; the summary stays in the result.
const childSection = main.all("section").find((item) => /Connected children/.test(item.textContent));
const liveLine = () => childSection.all("p").find((item) => item.getAttribute("role") === "status");
let resolveChild;
api.collectChildSessions = () => new Promise((resolve) => { resolveChild = resolve; });
const childRun = button("Collect", childSection).fire("click");
await flush();
assert.equal(liveLine().textContent, "Collecting…");
resolveChild({ imported: 12, batches: 1, result: { files_scanned: 200, files_remaining: 1234 } });
await flush();
assert.equal(liveLine().textContent, "Imported 12 turns · 1 page · 1,234 left");
resolveChild({ imported: 3, batches: 1, result: { files_scanned: 5, files_remaining: 0 } });
await childRun;
await flush();
assert.equal(liveLine().textContent, "");
assert.match(childSection.textContent, /Imported 15 turns in 2 batches\./);

// A child that reports files left is collected again until nothing is left (or nothing shrinks).
const left = [3, 1, 0];
const pagesSeen = [];
api.collectChildSessions = async (name, body) => {
  pagesSeen.push([name, body]);
  return { imported: 2, batches: 1, result: { files_scanned: 200, files_remaining: left[pagesSeen.length - 1] } };
};
await button("Collect", main.all("section").find((item) => /Connected children/.test(item.textContent))).fire("click");
assert.equal(pagesSeen.length, 3);
assert.match(main.textContent, /Imported 6 turns in 3 batches\./);
assert.doesNotMatch(main.textContent, /left; run Collect again/);
pagesSeen.length = 0;
api.collectChildSessions = async () => {
  pagesSeen.push(1);
  return { imported: 1, batches: 1, result: { files_scanned: 200, files_remaining: 4 } };
};
await button("Collect", main.all("section").find((item) => /Connected children/.test(item.textContent))).fire("click");
assert.equal(pagesSeen.length, 2, "a count that does not shrink stops the loop");
assert.match(main.textContent, /4 left; run Collect again to continue\./);
console.log("Console v2 import tests passed");
