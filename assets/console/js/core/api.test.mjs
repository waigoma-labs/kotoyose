import assert from "node:assert/strict";
import { test } from "node:test";
import { api, hostHasSandbox, placementChoices } from "./api.js";

function withMockFetch(fn) {
  const calls = [];
  const prevFetch = globalThis.fetch;
  globalThis.fetch = async (path, init = {}) => {
    calls.push({ path, method: init.method, headers: init.headers, body: init.body });
    return {
      status: 200,
      ok: true,
      text: async () => JSON.stringify({ ok: true }),
    };
  };
  return Promise.resolve()
    .then(() => fn(calls))
    .finally(() => {
      globalThis.fetch = prevFetch;
    });
}

test("api_component_paths", async () => {
  await withMockFetch(async (calls) => {
    await api.componentsCatalog();
    await api.models();
    await api.putModel("openrouter/openai/gpt-x", { label: "GPT X" });
    await api.deleteModel("openrouter/openai/gpt-x");
    await api.toolsets();
    await api.putToolset("coding", { description: "Coding" });
    await api.deleteToolset("coding");
    await api.places();
    await api.putPlace("win", { on: "child:win", roots: ["C:\\work"] });
    await api.deletePlace("win");
    await api.projects();
    await api.putProject("my proj", { label: "My Proj", place: "host", folder: "/work" });
    await api.deleteProject("my proj");
    await api.tags();
    await api.putTags("alias", "dev/main", ["work", "coding"]);
    await api.placeFolders("win");
    await api.placeFolders("win", "C:\\work");
    await api.createPlaceFolder("win", "C:\\work\\new");
    await api.recentFolders("win");
    await api.placeFile("my place", "/srv/a b/c#1.rs");
    await api.refreshModels();

    assert.deepEqual(
      calls.map((c) => [c.method, c.path]),
      [
        ["GET", "/admin/components/catalog"],
        ["GET", "/admin/models"],
        ["PUT", "/admin/models/openrouter%2Fopenai%2Fgpt-x"],
        ["DELETE", "/admin/models/openrouter%2Fopenai%2Fgpt-x"],
        ["GET", "/admin/toolsets"],
        ["PUT", "/admin/toolsets/coding"],
        ["DELETE", "/admin/toolsets/coding"],
        ["GET", "/admin/places"],
        ["PUT", "/admin/places/win"],
        ["DELETE", "/admin/places/win"],
        ["GET", "/admin/projects"],
        ["PUT", "/admin/projects/my%20proj"],
        ["DELETE", "/admin/projects/my%20proj"],
        ["GET", "/admin/tags"],
        ["PUT", "/admin/tags/alias/dev%2Fmain"],
        ["GET", "/admin/places/win/folders"],
        ["GET", "/admin/places/win/folders?path=C%3A%5Cwork"],
        ["POST", "/admin/places/win/folders"],
        ["GET", "/admin/places/win/folders/recent"],
        ["GET", "/admin/places/my%20place/file?path=%2Fsrv%2Fa%20b%2Fc%231.rs"],
        ["POST", "/admin/models/refresh"],
      ],
    );

    assert.deepEqual(JSON.parse(calls[2].body), { label: "GPT X" });
    assert.deepEqual(JSON.parse(calls[14].body), { tags: ["work", "coding"] });
    assert.deepEqual(JSON.parse(calls[17].body), { path: "C:\\work\\new" });
  });
});

test("chatStream passes body.selection through unchanged", async () => {
  await withMockFetch(async (calls) => {
    const selection = {
      model: "claude/opus",
      effort: "high",
      toolset: "coding",
      place: "host",
      approval: "edit-auto-ask",
      project: "web",
    };
    await api.chatStream(
      {
        model: "adhoc:opus/coding/host",
        stream: true,
        messages: [{ role: "user", content: "hi" }],
        selection,
        cwd: "/work/web",
        reasoning_effort: "high",
      },
      { conversationKey: "chat:1" },
    );
    assert.equal(calls.length, 1);
    assert.equal(calls[0].method, "POST");
    assert.equal(calls[0].path, "/admin/chat/completions");
    const sent = JSON.parse(calls[0].body);
    assert.deepEqual(sent.selection, selection);
    assert.equal(sent.model, "adhoc:opus/coding/host");
    assert.equal(sent.cwd, "/work/web");
    assert.equal(sent.reasoning_effort, "high");
  });
});

test("a download is checked before it is saved: the body is dropped, and a refusal carries the server's reason", async () => {
  const previous = globalThis.fetch;
  const calls = [];
  try {
    globalThis.fetch = async (path, init) => {
      calls.push({ path, signal: init.signal });
      return { status: 200, ok: true, text: async () => assert.fail("the file is not read into the page") };
    };
    await api.checkPlaceFileDownload("my dev", "/srv/a b.zip");
    assert.equal(calls[0].path, "/admin/places/my%20dev/file/download?path=%2Fsrv%2Fa%20b.zip");
    assert.equal(calls[0].signal.aborted, true);
    globalThis.fetch = async () => ({ status: 413, ok: false, text: async () => JSON.stringify({ detail: "too large" }) });
    await assert.rejects(api.checkPlaceFileDownload("dev", "/a"), { message: "too large", status: 413 });
  } finally {
    globalThis.fetch = previous;
  }
});

test("a Host without a sandbox does not offer isolated places", async () => {
  const previous = globalThis.fetch;
  const answer = (body) => { globalThis.fetch = async () => ({ status: 200, ok: true, text: async () => JSON.stringify(body) }); };
  const choices = ["local", "isolated", "child:laptop"];
  try {
    answer({ sandbox: false });
    await api.session();
    assert.equal(hostHasSandbox(), false);
    assert.deepEqual(placementChoices(choices), ["local", "child:laptop"]);
    assert.deepEqual(placementChoices([{ value: "isolated" }, { value: "local" }]), [{ value: "local" }]);
    assert.deepEqual(placementChoices([["local", "A"], ["isolated", "B"]], ([value]) => value), [["local", "A"]]);
    // An older Host does not say; it has one.
    answer({ user: "admin" });
    await api.session();
    assert.deepEqual(placementChoices(choices), choices);
  } finally {
    globalThis.fetch = previous;
  }
});
