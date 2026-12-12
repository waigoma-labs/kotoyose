// node tests/smoke/chat-shots.mjs <label> [--focus] [--out <dir>]
import { execFileSync } from "node:child_process";
import { mkdir, readFile, stat } from "node:fs/promises";
import { createRequire } from "node:module";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { FIXTURE_OWNERS, mixedSessions, pageOf } from "../support/chat-sessions-fixture.mjs";

const { positionals, values } = parseArgs({
  allowPositionals: true, options: { focus: { type: "boolean" }, out: { type: "string" } },
});
const [label] = positionals;
if (positionals.length !== 1 || !label || label.includes("/") || [".", ".."].includes(label)) {
  throw new Error("Usage: node tests/smoke/chat-shots.mjs <label> [--focus] [--out <dir>]");
}
const out = values.out ?? join("target/chat-shots", label);
await mkdir(out, { recursive: true });
const origin = "http://console.test";
const base = "/admin/ui/console/dev";
const assets = "assets/console";
const html = (await readFile(join(assets, "index.html"), "utf8")).replaceAll("__ASSET_BASE__", base);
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

const sessions = mixedSessions({ now: Date.now() });
const manual = sessions.find(item => item.origin_owner === FIXTURE_OWNERS.console);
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
Object.assign(manual, { title: "読書メモを JSON で管理する", model: "daily-chat", turn_count: turns.length });

const responses = new Map([
  ["/admin/session", { user: FIXTURE_OWNERS.console }],
  ["/admin/config", config],
  ["/admin/components/catalog", catalog],
  ["/admin/tags", { tags: {} }],
  ["/admin/host-update", {}],
  ["/admin/projects", { projects: [] }],
  ["/admin/children", { children: [] }],
  ["/admin/chat/turns", { turns: [] }],
  ["/admin/chat/agents", { agents: [] }],
  [`/admin/chat/conversation-agents/${key}`, { agents: [] }],
  [`/admin/sessions/${key}`, { ...manual, turns }],
  ...turns.map(({ id }) => [`/admin/interactions/${id}/events`, { events: [] }]),
]);

async function intercept(route) {
  const request = route.request();
  const url = new URL(request.url());
  const { pathname, searchParams } = url;
  if (url.origin !== origin && (request.resourceType() === "font" || url.hostname.startsWith("fonts."))) {
    return route.abort();
  }
  if (url.origin === origin && request.method() === "GET") {
    if (pathname === "/admin/ui") return route.fulfill({ contentType: "text/html", body: html });
    if (pathname.startsWith(base + "/")) {
      const path = join(assets, pathname.slice(base.length));
      if ((await stat(path, { throwIfNoEntry: false }))?.isFile()) return route.fulfill({ path });
    }
    if (pathname === "/admin/sessions") {
      return route.fulfill({ json: pageOf(sessions, {
        limit: Number(searchParams.get("limit") ?? 100),
        offset: Number(searchParams.get("offset")), q: searchParams.get("q"),
      }) });
    }
    if (responses.has(pathname)) return route.fulfill({ json: responses.get(pathname) });
  }
  console.error("unknown-path", pathname);
  return route.fulfill({ json: {} });
}

const modules = process.env.PLAYWRIGHT_NODE_MODULES || execFileSync("npm", ["root", "-g"], { encoding: "utf8" }).trim();
const { chromium } = createRequire(join(modules, "/"))("playwright");
const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_PATH || "/usr/bin/google-chrome" });
try {
  for (const [width, height] of [[360, 780], [412, 915], [1280, 860], [2048, 1036]]) {
    for (const [state, hash] of [["new", "#/chat"], ["conversation", `#/chat/${key}`]]) {
      const file = `${width}-${state}.png`;
      const page = await browser.newPage({ viewport: { width, height } });
      await page.route("**/*", intercept);
      if (values.focus) await page.addInitScript(() => localStorage.setItem("kotoyose.chat.focus", "1"));
      await page.goto(origin + "/admin/ui" + hash, { waitUntil: "networkidle" });
      const send = page.locator(".chat-send-btn");
      await send.waitFor();
      if (state === "conversation") {
        await page.locator("pre").first().waitFor();
        await page.locator("table").first().waitFor();
      }
      if (await page.evaluate(() => document.documentElement.scrollWidth > innerWidth)) {
        console.error("WARN horizontal-scroll", file);
      }
      if (await send.evaluate(button => button.getBoundingClientRect().bottom > innerHeight)) {
        console.error("WARN send-offscreen", file);
      }
      await page.screenshot({ path: join(out, file) });
      await page.close();
    }
  }
} finally {
  await browser.close();
}
