// node tests/smoke/chat-shots.mjs <label> [--panes] [--side] [--focus] [--context <tokens>] [--project-dialog] [--menu filter] [--dpr 2] [--clip <selector>] [--rules <json>] [--kind mine|auto|all] [--source all|kotoyose|claude|codex|cursor|grok] [--extras] [--blocked] [--mine-first] [--default-alias <name>] [--out <dir>]
import { execFileSync } from "node:child_process";
import { mkdir, readFile, stat } from "node:fs/promises";
import { createRequire } from "node:module";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { FIXTURE_OWNERS, mixedSessions, pageOf } from "../support/chat-sessions-fixture.mjs";

const repo = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const { positionals, values } = parseArgs({
  allowPositionals: true, options: { focus: { type: "boolean" }, out: { type: "string" }, rules: { type: "string" }, kind: { type: "string" }, source: { type: "string" }, extras: { type: "boolean" }, blocked: { type: "boolean" }, "mine-first": { type: "boolean" }, "default-alias": { type: "string" }, context: { type: "string" }, measure: { type: "boolean" }, panes: { type: "boolean" }, side: { type: "boolean" }, approval: { type: "boolean" }, "project-dialog": { type: "boolean" }, menu: { type: "string" }, dpr: { type: "string" }, clip: { type: "string" } },
});
const [label] = positionals;
if (positionals.length !== 1 || !label || label.includes("/") || [".", ".."].includes(label)) {
  throw new Error("Usage: node tests/smoke/chat-shots.mjs <label> [--focus] [--rules <json>] [--kind mine|auto|all] [--source all|kotoyose|claude|codex|cursor|grok] [--extras] [--blocked] [--mine-first] [--default-alias <name>] [--out <dir>]");
}
const out = values.out ? resolve(values.out) : join(repo, "target/chat-shots", label);
await mkdir(out, { recursive: true });
const origin = "http://console.test";
const base = "/admin/ui/console/dev";
const assetsDir = join(repo, "assets/console");
const html = (await readFile(join(assetsDir, "index.html"), "utf8")).replaceAll("__ASSET_BASE__", base);
const SEND_BUTTON = ".chat-send-btn";
const model = { connection: "local", place: "local", model_ref: "claude/sonnet" };
const config = {
  aliases: {
    "daily-chat": { ...model, approval_preset: "read-only" },
    coding: { ...model, cwd: "/workspace/demo" },
  },
  connections: { local: { driver: "claude.agent-sdk" } },
  pools: {},
};
const catalog = {
  aliases: Object.entries(config.aliases).map(([name, alias]) => ({
    name, ...alias, driver: config.connections[alias.connection].driver,
  })),
  combos: [], toolsets: [],
  models: [{
    model_ref: model.model_ref, label: "Sonnet", provider: "Claude",
    places: { local: { connection: model.connection } },
  }],
  places: [{ name: "local", on: "host", cwd: "/workspace", roots: ["/workspace"] }],
  presets: [{ id: "read-only", label: "Read only" }], default_preset: "read-only",
};
// --side compares the composer's model popup with the side chat's, so both get the same, longer list of models.
const connections = {
  "local": "subscription", "claude-key": "api_key", "openai-key": "api_key", "openai-sub": "subscription",
};
const shotModels = [
  ["claude", "sonnet", "Sonnet", ["local", "claude-key"]],
  ["claude", "opus", "Opus", ["local", "claude-key"]],
  ["claude", "haiku", "Haiku", ["local"], { efforts: [] }],
  ["claude", "sonnet-4-5", "Sonnet 4.5", ["local"], { older: true }],
  ["openai", "gpt-5", "GPT-5", ["openai-sub", "openai-key"]],
  ["openai", "gpt-5-mini", "GPT-5 mini", ["openai-key"], { disabled: true }],
  ["openrouter", "qwen", "Qwen 3 Coder", ["openai-key"]],
].map(([provider, id, label, names, extra = {}]) => ({
  ref: `${provider}/${id}`, provider, label, names, efforts: extra.efforts ?? ["low", "medium", "high"],
  older: extra.older === true, disabled: extra.disabled === true,
}));
if (values.side) {
  catalog.models = shotModels.map(({ ref, provider, label, names, efforts, older }) => ({
    model_ref: ref, label, provider, efforts, latest_in_family: !older,
    connections: names.map((name) => ({ name, auth: connections[name], places: ["local"] })),
    places: { local: { connection: names[0] } },
  }));
}

const sessions = mixedSessions({ now: Date.now() });
const manual = sessions.find(item => item.origin_owner === FIXTURE_OWNERS.console);
if (!manual) {
  console.error('fixture has no console-owned (origin_owner "admin") session; cannot build the conversation shots');
  process.exit(1);
}
const key = encodeURIComponent(manual.conversation_key);
const turns = [
  {
    prompt: "読書メモを JSON で管理したいです。どんな項目が必要ですか？",
    response: "まずは書名と読了日を記録しましょう。感想は後から追加できます。",
  },
  {
    prompt: "未読の本も一緒に保存できますか？",
    response: "はい。未読なら読了日を null にすると、日付の有無で判別できます。",
  },
  {
    prompt: "具体例と、項目ごとの入力ルールを教えてください。",
    response: [
      "例えば、読みかけの本はこう記録します。", "",
      "```json", '{ "title": "星空の散歩道", "finished": null }', "```", "",
      "| 項目 | 入力ルール |", "| --- | --- |", "| title | 書名を文字列で入力 |",
      "| finished | 読了日は YYYY-MM-DD 形式、未読は null |",
    ].join("\n"),
  },
].map((turn, i) => ({ ...turn, id: i + 1, status: "completed", model: "daily-chat" }));
// Tool calls that changed two files (one twice), so the Changes panel has something to group, and a delegated agent that
// is still running (with a pending approval under --approval, which opens the side pane by itself).
const diffEvents = [
  { seq: 2, kind: "tool_call", payload: { type: "tool_call", id: "edit-1", tool_kind: "edit", title: "Edit" } },
  { seq: 3, kind: "tool_call_update", payload: { type: "tool_call_update", id: "edit-1", status: "completed", output: { diffs: [{
    path: "assets/console/js/pages/chat/side-pane.js", old_text: "const width = 340;\nconst open = false;\n", new_text: "const width = loadWidth() ?? 340;\nconst open = loadOpen();\nconst panel = loadPanel();\n" }] } } },
  { seq: 4, kind: "tool_call", payload: { type: "tool_call", id: "edit-2", tool_kind: "edit", title: "Edit" } },
  { seq: 5, kind: "tool_call_update", payload: { type: "tool_call_update", id: "edit-2", status: "completed", output: { diffs: [{
    path: "tests/console_chat_side_pane.mjs", old_text: "", new_text: "test(\"opens\", async () => {\n  assert.ok(true);\n});\n" }] } } },
  { seq: 6, kind: "tool_call", payload: { type: "tool_call", id: "edit-3", tool_kind: "edit", title: "Edit" } },
  { seq: 7, kind: "tool_call_update", payload: { type: "tool_call_update", id: "edit-3", status: "completed", output: { diffs: [{
    path: "assets/console/js/pages/chat/side-pane.js", old_text: "const panel = loadPanel();\n", new_text: "const panel = loadPanel(key);\n" }] } } },
];
const approvals = values.approval ? [{ request_id: "req-1", title: "Run cargo test", tool_kind: "execute" }] : [];
const agent = {
  task_id: "task-1", conversation_id: "child-1", label: "reviewer · read-only", status: "running",
  started_at: new Date(Date.now() - 4 * 60_000).toISOString(), ended_at: null,
  tool: { title: "Bash", status: "in_progress" }, approvals, delivered: false, error: null,
};
// "mine-first" serves the Console-owned items first, so the sidebar list leads with them.
const served = values["mine-first"]
  ? [...sessions.filter(item => item.owners.includes(FIXTURE_OWNERS.console)), ...sessions.filter(item => !item.owners.includes(FIXTURE_OWNERS.console))]
  : sessions;
Object.assign(manual, { title: "読書メモを JSON で管理する", model: "daily-chat", turn_count: turns.length });

// The models the side chat can be asked with; the data policy refuses some of them.
const CONSENT = "Needs your consent to share this conversation, which side chat doesn't ask for.";
const sideCurrent = { model: "claude/sonnet", effort: "medium", connection: "local" };
const sideModels = {
  current: sideCurrent,
  main: sideCurrent,
  options: shotModels.map(({ ref, provider, label, names, efforts, older, disabled }) => ({
    model: ref, provider, label, efforts, default_effort: efforts.length ? "medium" : null, older,
    disabled: disabled ? CONSENT : null,
    connections: names.map((name) => ({ name, auth: connections[name], disabled: disabled ? CONSENT : null })),
    default_connection: names[0],
  })),
};
// The side chat of the open conversation; --side swaps in one state per shot.
const sideTurn = (id, question, response, extra = {}) => ({
  interaction_id: 100 + id, request_id: `side-req-${id}`, question, response, status: "completed", error: null, ...extra,
});
const sideView = (extra = {}) => ({
  conversation_key: manual.conversation_key, supported: true, reason: null, side_conversation_key: null, turn_id: null,
  turns: [], model: sideModels, ...extra,
});
const sideAnswers = [
  sideTurn(1, "ここまでで決まった項目を一覧にしてください。", [
    "決まったのは次の 2 つです。", "", "- `title`: 書名", "- `finished`: 読了日 (未読は `null`)", "",
    "```json", '{ "title": "星空の散歩道", "author": "未定", "finished": null, "memo": "図書館で借りた本。返却は来週まで" }', "```",
  ].join("\n")),
  sideTurn(2, "Is there anything in the table that conflicts with an empty string?", [
    "| Field | Rule |", "| --- | --- |", "| title | a non-empty string |", "| finished | `YYYY-MM-DD` or `null` |", "",
    "An empty string is not allowed for either. See [the draft](file:docs/reading-list.md).",
  ].join("\n")),
];
const sideStates = {
  empty: sideView(),
  replies: sideView({ side_conversation_key: "side-1", turns: sideAnswers }),
  running: sideView({
    side_conversation_key: "side-1", turn_id: "side-turn",
    turns: [sideAnswers[0], sideTurn(3, "未読の本を日付順に並べるには？", null, { status: "in_progress" })],
  }),
  failed: sideView({
    side_conversation_key: "side-1",
    turns: [
      sideTurn(4, "もう一度まとめて。", "途中まで書いた返答", { status: "failed", error: "turn cancelled" }),
      sideTurn(5, "Summarize the rules.", null, { status: "failed", error: "The model provider is overloaded (529). Try again in a moment." }),
    ],
  }),
  unavailable: sideView({
    model: null, supported: false, reason: { code: "side_unsupported_child", message: "side chat is not available on a Child" },
  }),
  "unavailable-with-turns": sideView({
    model: null, supported: false, reason: { code: "side_consent_required", message: "consent" }, side_conversation_key: "side-1",
    turns: sideAnswers.slice(0, 1),
  }),
};
let sideState = "empty";

// Keyed by "METHOD /path". `reply` is a JSON value or a function receiving the URL.
// `query` lists the query parameters the route reads; any other parameter is reported.
const routes = new Map([
  ["GET /admin/session", { reply: { user: FIXTURE_OWNERS.console } }],
  ["GET /admin/config", { reply: config }],
  ["GET /admin/components/catalog", { reply: () => values.blocked ? { ...catalog, aliases: [], models: [] } : catalog }],
  ["GET /admin/tags", { reply: { tags: {} } }],
  ["GET /admin/host-update", { reply: {} }],
  ["GET /admin/projects", { reply: { projects: [] } }],
  ["GET /admin/children", { reply: { children: [] } }],
  ["GET /admin/chat/turns", { reply: { turns: [] } }],
  ["GET /admin/push/subscriptions", { reply: { subscriptions: [] } }],
  [`GET /admin/chat/memo/${key}`, { reply: { items: [], open: 0 } }],
  [`GET /admin/chat/side/${key}`, { reply: () => sideStates[sideState] }],
  ["GET /admin/chat/agents", { reply: { conversations: { [manual.conversation_key]: { running: 1, approvals: approvals.length, pending_notices: 0, parent_turn_id: null, last_wake: null } } } }],
  [`GET /admin/chat/conversation-agents/${key}`, { reply: { agents: [agent], pending_notices: 0, chain: { count: 0, limit: 30, stopped: false }, wake_error: null, parent_turn_id: null } }],
  [`GET /admin/sessions/${key}`, { reply: { ...manual, turns } }],
  ["GET /admin/sessions", {
    query: ["limit", "offset", "q"],
    reply: ({ searchParams }) => pageOf(served, {
      limit: Number(searchParams.get("limit") ?? 100),
      offset: Number(searchParams.get("offset")), q: searchParams.get("q"),
    }),
  }],
  // The latest turn's usage drives the composer's context ring.
  ...turns.map(({ id }) => [`GET /admin/interactions/${id}/events`, {
    query: ["after_seq"],
    reply: { events: [...(id === 3 ? diffEvents : []), { seq: 1, kind: "usage", payload: { type: "usage", prompt_tokens: 900, completion_tokens: 120, context_tokens: values.context ? Number(values.context) : 21_900 * id, context_window: 400_000 } }] },
  }]),
]);

function ignoredParams(url, allowed) {
  const extra = [...new Set(url.searchParams.keys())].filter(name => !allowed.includes(name));
  if (extra.length) {
    const params = extra.map(name => `${name}=${url.searchParams.get(name)}`).join("&");
    console.error("ignored-query", url.pathname, params);
  }
}

async function intercept(route) {
  const request = route.request();
  const url = new URL(request.url());
  const { pathname } = url;
  const method = request.method();
  if (url.origin !== origin && (request.resourceType() === "font" || url.hostname.startsWith("fonts."))) {
    return route.abort();
  }
  if (url.origin === origin && method === "GET") {
    if (pathname === "/admin/ui") {
      ignoredParams(url, []);
      return route.fulfill({ contentType: "text/html", body: html });
    }
    if (pathname.startsWith(base + "/")) {
      const path = join(assetsDir, pathname.slice(base.length));
      if ((await stat(path, { throwIfNoEntry: false }))?.isFile()) {
        ignoredParams(url, []);
        return route.fulfill({ path });
      }
    }
  }
  const spec = routes.get(`${method} ${pathname}`);
  if (url.origin === origin && spec) {
    ignoredParams(url, spec.query ?? []);
    const body = typeof spec.reply === "function" ? spec.reply(url) : spec.reply;
    return route.fulfill({ json: body });
  }
  console.error("unknown-path", `${method} ${pathname}`);
  return route.fulfill({ json: {} });
}

const modules = process.env.PLAYWRIGHT_NODE_MODULES || execFileSync("npm", ["root", "-g"], { encoding: "utf8" }).trim();
const { chromium } = createRequire(join(modules, "/"))("playwright");
const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_PATH || "/usr/bin/google-chrome" });
try {
  for (const [width, height] of [[360, 780], [412, 915], [1280, 860], [2048, 1036]]) {
    for (const [state, hash] of [["new", "#/chat"], ["conversation", `#/chat/${key}`]]) {
      const file = `${width}-${state}.png`;
      try {
        const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: Number(values.dpr ?? 1) });
        try {
          await page.route("**/*", intercept);
          if (values.rules) await page.addInitScript((rules) => localStorage.setItem("kotoyose.chat.historyRules", rules), values.rules);
          if (values.kind) await page.addInitScript((kind) => localStorage.setItem("kotoyose.chat.historyKind", kind), values.kind);
          if (values.source) await page.addInitScript((source) => localStorage.setItem("kotoyose.chat.historySource", source), values.source);
          if (values.focus) await page.addInitScript(() => localStorage.setItem("kotoyose.chat.focus", "1"));
          if (values["default-alias"]) await page.addInitScript((name) => localStorage.setItem("kotoyose.chat.defaultAlias", name), values["default-alias"]);
          await page.goto(origin + "/admin/ui" + hash, { waitUntil: "networkidle" });
          const send = page.locator(SEND_BUTTON).first();
          await send.waitFor();
          if (state === "conversation") {
            await page.locator("pre").first().waitFor();
            await page.locator("table").first().waitFor();
          }
          if (await page.evaluate(() => document.documentElement.scrollWidth > innerWidth)) {
            console.error("WARN horizontal-scroll", file);
          }
          if (await send.evaluate(button => {
            const { top, bottom } = button.getBoundingClientRect();
            return top < 0 || bottom > innerHeight;
          })) {
            console.error("WARN send-offscreen", file);
          }
          await (values.clip ? page.locator(values.clip).first() : page).screenshot({ path: join(out, file) });
        } finally {
          await page.close();
        }
      } catch (error) {
        throw new Error(`failed while producing ${file}: ${error.message}`, { cause: error });
      }
    }
  }
  const shoot = async (file, viewport, hash, act, device = {}) => {
    const page = await browser.newPage({ viewport, deviceScaleFactor: Number(values.dpr ?? 1), ...device });
    try {
      await page.route("**/*", intercept);
      if (values.rules) await page.addInitScript((rules) => localStorage.setItem("kotoyose.chat.historyRules", rules), values.rules);
      if (values.kind) await page.addInitScript((kind) => localStorage.setItem("kotoyose.chat.historyKind", kind), values.kind);
      if (values.source) await page.addInitScript((source) => localStorage.setItem("kotoyose.chat.historySource", source), values.source);
      if (values.focus) await page.addInitScript(() => localStorage.setItem("kotoyose.chat.focus", "1"));
      if (values["default-alias"]) await page.addInitScript((name) => localStorage.setItem("kotoyose.chat.defaultAlias", name), values["default-alias"]);
      await page.goto(origin + "/admin/ui" + hash, { waitUntil: "networkidle" });
      await page.locator(SEND_BUTTON).first().waitFor();
      await act(page);
      await page.screenshot({ path: join(out, file) });
    } finally {
      await page.close();
    }
  };
  // --measure: bounding boxes of the header and bottom-row controls at 360px; each must be 44px+ and none may intersect.
  if (values.measure) {
    await shoot("360-measure.png", { width: 360, height: 780 }, `#/chat/${key}`, async (page) => {
      // `selectors` maps a group name to the controls to box; each group must be 44px+ and non-overlapping.
      const measure = (selectors) => page.evaluate((groupsBySelector) => {
        const visible = (node) => { const r = node.getBoundingClientRect(); return r.width > 0 && r.height > 0; };
        const groups = Object.fromEntries(Object.entries(groupsBySelector).map(([name, selector]) => [
          name, name === "bottom"
            ? [...document.querySelector(".chat-send-btn").parentElement.children].filter(visible)
            : [...document.querySelectorAll(selector)].filter(visible)]));
        return Object.fromEntries(Object.entries(groups).map(([name, nodes]) => {
          const boxes = nodes.map((node) => {
            const r = node.getBoundingClientRect();
            return { id: (node.getAttribute("aria-label") || node.textContent || node.className).trim().slice(0, 18), x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) };
          });
          const small = boxes.filter((b) => b.w < 44 || b.h < 44).map((b) => b.id);
          const overlaps = [];
          for (let i = 0; i < boxes.length; i++) for (let j = i + 1; j < boxes.length; j++) {
            const a = boxes[i], b = boxes[j];
            if (a.x < b.x + b.w - 0.5 && b.x < a.x + a.w - 0.5 && a.y < b.y + b.h - 0.5 && b.y < a.y + a.h - 0.5) overlaps.push(`${a.id} x ${b.id}`);
          }
          return [name, { boxes, small, overlaps }];
        }));
      }, selectors);
      const report = await measure({ header: ".chat-header button, .chat-header a", bottom: "" });
      // The pane drawer: the empty pane, the "+" menu, Agents and Changes (first file open), every button and link in each.
      await page.waitForTimeout(300);
      if (await page.locator(".chat-side-pane[data-drawer-open]").count() === 0) {
        await page.getByRole("button", { name: /^Side panel/ }).click();
      }
      await page.locator(".chat-side-pane[data-drawer-open]").waitFor();
      const inPane = ".chat-side-pane[data-drawer-open] :is(button, a)";
      const closeAllTabs = async () => {
        for (let guard = 0; guard < 4 && await page.locator(".chat-side-tab-close:visible").count() > 0; guard++) {
          await page.locator(".chat-side-tab-close:visible").first().click();
        }
      };
      await closeAllTabs();
      Object.assign(report, await measure({ paneEmpty: inPane }));
      await page.locator('.chat-side-row[data-panel="agents"]').click();
      await page.locator(".chat-agent-row").first().waitFor();
      Object.assign(report, await measure({ paneAgents: inPane }));
      await page.getByRole("button", { name: "Open panel", exact: true }).click();
      await page.locator(".chat-side-menu:not([hidden])").waitFor();
      Object.assign(report, await measure({ paneMenu: inPane }));
      await page.locator('.chat-side-menu-item[data-panel="changes"]').click();
      await page.locator(".chat-change-row").first().click();
      Object.assign(report, await measure({ paneChanges: inPane }));
      await page.keyboard.press("Escape");
      await page.getByRole("button", { name: "Chats", exact: true }).click();
      await page.locator(".chat-sidebar[data-drawer-open]").waitFor();
      Object.assign(report, await measure({ drawer: ".chat-sidebar[data-drawer-open] button" }));
      console.log(JSON.stringify(report));
    });
  }
  // The side pane in both views at 1280 and 360: empty pane, "+" menu, Changes (first file open) and Agents; plus the Trajectory tab.
  if (values.panes) {
    for (const width of [1280, 360]) {
      const viewport = { width, height: width > 640 ? 860 : 780 };
      const openPane = async (page) => {
        // With --approval the pane has opened by itself.
        await page.waitForTimeout(300);
        if (await page.locator(".chat-side-pane:not([hidden])").count() === 0) await page.getByRole("button", { name: /^Side panel/ }).click();
        await page.locator(".chat-side-pane:not([hidden])").waitFor();
      };
      const closeAgentsTab = async (page) => {
        // With --approval a desktop pane has opened on Agents by itself; a phone has not.
        const close = page.locator('.chat-side-tab[data-panel="agents"] .chat-side-tab-close');
        if (values.approval && await close.count() > 0) await close.click();
      };
      // Opens a panel as a tab from the empty pane's list or the "+" menu, then shows it.
      const openAs = async (page, id) => {
        if (await page.locator(".chat-side-row:visible").count() > 0) await page.locator(`.chat-side-row[data-panel="${id}"]`).click();
        else {
          await page.getByRole("button", { name: "Open panel", exact: true }).click();
          await page.locator(`.chat-side-menu-item[data-panel="${id}"]`).click();
        }
      };
      await shoot(`${width}-pane-empty.png`, viewport, `#/chat/${key}`, async (page) => {
        await openPane(page);
        await closeAgentsTab(page);
        await page.locator(".chat-side-row").first().waitFor();
        await page.waitForTimeout(250);
      });
      await shoot(`${width}-pane-changes.png`, viewport, `#/chat/${key}`, async (page) => {
        await openPane(page);
        await openAs(page, "changes");
        await page.locator(".chat-change-row").first().waitFor();
        await page.locator(".chat-change-row").first().click();
        await page.waitForTimeout(250);
      });
      await shoot(`${width}-pane-menu.png`, viewport, `#/chat/${key}`, async (page) => {
        await openPane(page);
        await openAs(page, "changes");
        await page.getByRole("button", { name: "Open panel", exact: true }).click();
        await page.locator(".chat-side-menu:not([hidden])").waitFor();
        await page.waitForTimeout(250);
      });
      await shoot(`${width}-pane-agents.png`, viewport, `#/chat/${key}`, async (page) => {
        await openPane(page);
        if (await page.locator(".chat-side-tab[data-panel=\"agents\"]").count() === 0) await openAs(page, "agents");
        await page.locator(".chat-agent-row").first().waitFor();
        await page.waitForTimeout(250);
      });
      // Two tabs at once: Changes behind, Agents in front.
      if (!values.approval) {
        await shoot(`${width}-pane-two-tabs.png`, viewport, `#/chat/${key}`, async (page) => {
          await openPane(page);
          await openAs(page, "changes");
          await openAs(page, "agents");
          await page.locator(".chat-agent-row").first().waitFor();
          await page.waitForTimeout(250);
        });
      }
      // The tabs are behind the drawer that an approval opens by itself.
      if (!values.approval) {
        await shoot(`${width}-top.png`, viewport, `#/chat/${key}`, async (page) => {
          await page.evaluate(() => scrollTo(0, 0));
          await page.waitForTimeout(150);
        });
        await shoot(`${width}-trajectory.png`, viewport, `#/chat/${key}`, async (page) => {
          await page.getByRole("tab", { name: "Trajectory" }).click();
          await page.locator(".chat-traj-row").first().waitFor();
          await page.waitForTimeout(250);
        });
      }
    }
  }
  // The Side chat tab at 360 and 1280, and at a phone with the soft keyboard up (the viewport left above it).
  if (values.side) {
    const frames = [
      { object: "kotoyose.event", kind: "thinking_delta", text: "日付の形式と null の扱いを確認する。" },
      { choices: [{ delta: { content: "`finished` が `null` の本を先に分けてから、残りを日付の文字列で並べます。`YYYY-MM-DD` はそのまま比較できます" } }] },
    ].map((data, id) => `id: ${id}\ndata: ${JSON.stringify(data)}\n\n`).join("");
    // A phone is shot as a touch screen, so the coarse-pointer sizes apply.
    const deviceOf = (width) => (width <= 640 ? { hasTouch: true, isMobile: true } : {});
    const openSideChat = async (page) => {
      await page.getByRole("button", { name: /^Side panel/ }).click();
      await page.locator(".chat-side-pane:not([hidden])").waitFor();
      await page.locator('.chat-side-row[data-panel="side"]').click();
      await page.locator(".chat-sidechat").waitFor();
    };
    for (const [width, height, suffix] of [[360, 780, ""], [360, 420, "-keyboard"], [1280, 860, ""]]) {
      for (const state of Object.keys(sideStates)) {
        sideState = state;
        let attaches = 0;
        await shoot(`${width}-side-${state}${suffix}.png`, { width, height }, `#/chat/${key}`, async (page) => {
          // The first attach sends what there is; the reconnect after it stays open, so the turn keeps running.
          await page.route("**/admin/chat/turns/side-turn/events*", (route) => {
            attaches += 1;
            if (attaches === 1) return route.fulfill({ contentType: "text/event-stream", body: frames });
            return undefined;
          });
          await openSideChat(page);
          if (state === "running") await page.getByRole("button", { name: "Stop", exact: true }).waitFor();
          if (state === "empty") {
            await page.getByRole("textbox", { name: "Side question" }).fill("この形式で足りないものはありますか？");
          }
          await page.waitForTimeout(400);
          const problems = await page.evaluate(() => {
            const found = [];
            if (document.documentElement.scrollWidth > innerWidth) found.push("horizontal-scroll");
            const pane = document.querySelector(".chat-side-pane").getBoundingClientRect();
            for (const node of document.querySelectorAll(".chat-sidechat-box:not([hidden]), .chat-sidechat-head:not([hidden])")) {
              const box = node.getBoundingClientRect();
              if (box.bottom > innerHeight + 0.5 || box.right > pane.right + 0.5 || box.top < 0) found.push(`${node.className} offscreen`);
            }
            return found;
          });
          for (const problem of problems) console.error("WARN", problem, `${width}x${height} ${state}`);
          if (width <= 640) {
            const small = await page.evaluate(() => [...document.querySelectorAll(".chat-sidechat button")]
              .map((node) => [node.getAttribute("aria-label") || node.textContent, node.getBoundingClientRect()])
              .filter(([, box]) => box.width > 0 && (box.width < 43.5 || box.height < 43.5))
              .map(([name, box]) => `${name} ${Math.round(box.width)}x${Math.round(box.height)}`));
            if (small.length) console.error("WARN small-target", `${width}x${height} ${state}`, small.join(", "));
          }
        }, deviceOf(width));
      }
      // The model menu open, the hint after picking another model, and an answer copied into the composer.
      sideState = "replies";
      const openMenu = async (page) => {
        await openSideChat(page);
        await page.getByRole("button", { name: /^Side chat model/ }).click();
        await page.locator(".chat-sidechat .chat-selection-popup").waitFor();
        await page.waitForTimeout(300);
        const box = await page.locator(".chat-sidechat .chat-selection-popup").boundingBox();
        if (box.x < -0.5 || box.y < -0.5 || box.x + box.width > width + 0.5 || box.y + box.height > height + 0.5) {
          console.error("WARN menu-offscreen", `${width}x${height}`, JSON.stringify(box));
        }
      };
      await shoot(`${width}-side-menu${suffix}.png`, { width, height }, `#/chat/${key}`, openMenu, deviceOf(width));
      await shoot(`${width}-side-switched${suffix}.png`, { width, height }, `#/chat/${key}`, async (page) => {
        await openMenu(page);
        await page.getByRole("radio", { name: /^Opus/ }).or(page.getByRole("menuitemradio", { name: /^Opus/ })).first().click();
        await page.locator(".chat-sidechat-switch:not([hidden])").waitFor();
        await page.getByRole("button", { name: "Add to message" }).first().click();
        await page.waitForTimeout(200);
      }, deviceOf(width));
    }
    // The composer's model popup and the side chat's, side by side: the list, a row's settings panel and a search.
    for (const [width, height] of [[1280, 860], [360, 780]]) {
      const surfaces = {
        main: { hash: "#/chat", scope: ".chat-selection-row", open: (page) => page.locator('[data-selection="model"]').click() },
        side: {
          hash: `#/chat/${key}`, scope: ".chat-sidechat",
          open: async (page) => {
            await openSideChat(page);
            await page.getByRole("button", { name: /^Side chat model/ }).click();
          },
        },
      };
      for (const [surface, { hash, scope, open }] of Object.entries(surfaces)) {
        for (const view of ["list", "panel", "search"]) {
          sideState = "replies";
          await shoot(`${width}-picker-${surface}-${view}.png`, { width, height }, hash, async (page) => {
            await open(page);
            const popup = page.locator(`${scope} .chat-selection-popup`);
            await popup.waitFor();
            if (view === "panel") {
              const more = popup.locator(".chat-menu-row", { hasText: "Sonnet" }).first().locator(".chat-menu-more");
              if (await more.count()) await more.click();
            }
            const search = popup.getByRole("searchbox");
            if (view === "search" && await search.count()) await search.fill("o");
            await page.waitForTimeout(300);
            // Nothing of the popup or its panel may be off screen, clipped by the pane or covered.
            const problems = await page.evaluate((selector) => {
              const found = [];
              if (document.documentElement.scrollWidth > innerWidth) found.push("horizontal-scroll");
              for (const node of document.querySelectorAll(`${selector} :is(.chat-selection-popup, .chat-selection-side)`)) {
                const box = node.getBoundingClientRect();
                if (box.left < -0.5 || box.top < -0.5 || box.right > innerWidth + 0.5 || box.bottom > innerHeight + 0.5) {
                  found.push(`${node.className} offscreen`);
                }
                const xs = [box.left + 6, box.right - 6];
                const ys = [box.top + 6, box.bottom - 6];
                if (xs.some((x) => ys.some((y) => !node.closest(".chat-selection-popup").contains(document.elementFromPoint(x, y))))) {
                  found.push(`${node.className} clipped or covered`);
                }
              }
              return found;
            }, scope);
            for (const problem of problems) console.error("WARN", problem, `${width} ${surface} ${view}`);
          }, deviceOf(width));
        }
      }
    }
  }
  // Opens the sidebar first on a phone, where the history column is a drawer.
  const openSidebar = async (page, width) => {
    if (width <= 640) {
      await page.getByRole("button", { name: "Chats", exact: true }).click();
      await page.locator(".chat-sidebar[data-drawer-open]").waitFor();
    }
  };
  if (values.menu === "filter") {
    for (const width of [1280, 360]) {
      await shoot(`${width}-filter-menu.png`, { width, height: width > 640 ? 860 : 780 }, "#/chat", async (page) => {
        await openSidebar(page, width);
        await page.locator(".chat-filter-trigger:visible").first().click();
        await page.locator(".chat-filter-menu-items:visible").waitFor();
      });
    }
  }
  if (values["project-dialog"]) {
    for (const width of [1280, 360]) {
      await shoot(`${width}-project-dialog.png`, { width, height: width > 640 ? 860 : 780 }, "#/chat", async (page) => {
        await openSidebar(page, width);
        await page.getByRole("button", { name: /^New project/ }).locator("visible=true").first().click();
        await page.locator("dialog").waitFor();
        await page.waitForTimeout(200);
      });
    }
  }
  if (values.extras) {
    await shoot("360-drawer.png", { width: 360, height: 780 }, "#/chat", async (page) => {
      await page.getByRole("button", { name: "Chats", exact: true }).click();
      await page.locator(".chat-search-line").waitFor();
    });
    await shoot("360-menu.png", { width: 360, height: 780 }, `#/chat/${key}`, async (page) => {
      await page.getByRole("button", { name: "Conversation actions" }).click();
      await page.locator(".chat-header-menu-items").waitFor();
    });
    for (const width of [1280, 360]) {
      await shoot(`${width}-preferences.png`, { width, height: width > 640 ? 860 : 780 }, "#/chat", async (page) => {
        await openSidebar(page, width);
        await page.getByRole("button", { name: /^Preferences/ }).locator("visible=true").first().click();
        await page.locator("dialog").waitFor();
        await page.waitForTimeout(200);
      });
    }
  }
} finally {
  await browser.close();
}
