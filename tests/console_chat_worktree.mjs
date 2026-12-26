// The worktree chip follows the agent: it names the worktree the agent moved into by itself.
import assert from "node:assert/strict";
import { test as nodeTest } from "node:test";
import { withChatCatalog } from "./support/chat-catalog.mjs";
import { flush, installFakeDom } from "./support/fake-dom.mjs";

installFakeDom();
globalThis.location = { hash: "#/chat", pathname: "/admin/ui", search: "", assign() {} };
globalThis.history = { replaceState() {} };

const { api } = await import("../assets/console/js/core/api.js");
const { el } = await import("../assets/console/js/core/dom.js");
const { renderChat } = await import("../assets/console/js/pages/chat/index.js");
const { turnStore } = await import("../assets/console/js/pages/chat/turn-store.js");

const config = { aliases: {}, connections: { c: { driver: "codex" } }, pools: {} };
const test = withChatCatalog(nodeTest, api, config);
const root = "/custom/app";
const wt = (name) => `${root}/.worktrees/${name}`;
const catalog = {
  aliases: [], toolsets: [],
  models: [{ model_ref: "codex/sol", label: "sol", provider: "Codex", places: { host: { connection: "c" } } }],
  places: [{ name: "host", on: "host", browse: "host", cwd: "/custom", roots: ["/custom"] }],
  presets: [{ id: "full", label: "Full" }], default_preset: "full",
};

const main = el("main");
document.body.append(main);
const chip = () => main.all("button").find((b) => b.getAttribute("data-selection") === "worktree");
const radios = () => main.all("div").find((node) => node.getAttribute("role") === "dialog").all("button")
  .filter((node) => node.getAttribute("role") === "radio");
const lines = () => radios()
  .map((node) => `${node.getAttribute("aria-checked") === "true" ? "* " : ""}${node.children.map((c) => c.textContent).join(" | ")}`);

async function open(command, cwd = root) {
  turnStore._resetForTest();
  const patches = [];
  Object.assign(api, {
    children: async () => ({ children: [] }), componentsCatalog: async () => catalog, tags: async () => ({}),
    recentFolders: async () => ({ folders: [wt("gone"), wt("v270")].map((path) => ({ path })) }), sessions: async () => ({ items: [], total: 0 }),
    chatTurns: async () => ({ turns: [] }), chatQueue: async () => ({ items: [], held: null, idle: true }),
    connections: async () => ({ connections: [] }), interactionEvents: async () => ({ items: [] }),
    placeFolders: async (_place, path) => {
      if (path !== `${root}/.worktrees`) throw new Error("not found");
      return { directories: ["v269", "v270", "a1"].map((name) => ({ name, path: `${path}/${name}` })) };
    },
    putSessionSettings: async (body) => { patches.push(body); return {}; },
    sessionDetail: async () => ({
      settings: { model: "codex/sol", place: "host", cwd },
      turns: [{
        id: "t1", model: "codex/sol", status: "completed", prompt: "Build it",
        events: [{ kind: "tool_call", payload: { type: "tool_call", id: "call", tool_kind: "execute", input: { command } } }],
      }],
    }),
  });
  const cleanup = await renderChat(main, { config, rest: ["chat:worktree"] });
  await flush();
  return { cleanup, patches };
}

test("the chip names the worktree the agent moved into, and choosing it starts there", async () => {
  const { cleanup, patches } = await open(`cd ${wt("v269")} && make`);
  try {
    assert.equal(chip().parentElement.hidden, false);
    assert.equal(chip().textContent, "v269");
    assert.ok(chip().classList.contains("is-working-in"));
    assert.match(chip().getAttribute("title"), /The agent is working in .*v269\. The next message still starts in \/custom\/app;/);
    await chip().fire("click");
    await flush();
    assert.deepEqual(lines(), ["* app | Repository", "v269 | Agent is working here", "v270", "a1"],
      "the agent's first, then the used ones that still exist, then the rest");
    await radios()[1].fire("click");
    await flush();
    assert.equal(patches.at(-1).cwd, wt("v269"));
    assert.equal(chip().getAttribute("title"), `Git worktree: ${wt("v269")}`);
    assert.ok(!chip().classList.contains("is-working-in"));
  } finally { cleanup(); }
});

test("a worktree chosen for the conversation wins over the agent's", async () => {
  const { cleanup } = await open(`cd ${wt("v269")} && make`, wt("v270"));
  try {
    assert.equal(chip().textContent, "v270");
  } finally { cleanup(); }
});

test("without a move the chip only offers the choice", async () => {
  const { cleanup } = await open("make");
  try {
    assert.equal(chip().textContent, "Worktrees");
  } finally { cleanup(); }
});
