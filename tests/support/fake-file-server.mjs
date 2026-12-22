// `/admin/files` の偽サーバー: fetch の段で差し替えるので、api.js の送り方 (ヘッダー・生バイト) もそのまま通る。
// 振る舞いは Host の受け取りに合わせる (offset 違いは 409 {received}、無い id は 404)。`fail` で次の応答を差し込む。
// `machine` が `child:` なら完了のあと `delivering` になり、試験が `files.get(id)` の `state` / `sent` / `failure` で進める。
// `adopt` は直接渡し (`file-adopt/1`) のできる Child: `direct: true` の行は中身を受けず、`complete` の `{size, sha256}` で進む。

export function fakeFileServer({ chunkBytes = 4, machine = "host", adopt = false } = {}) {
  const files = new Map();
  const calls = [];
  const failures = [];
  let held = null;
  let serial = 0;

  const json = (status, body) => ({
    status, ok: status >= 200 && status < 300,
    text: async () => (body === undefined ? "" : typeof body === "string" ? body : JSON.stringify(body)),
  });
  const gone = () => json(404, { detail: "This upload is no longer available. Attach the file again." });

  async function handle(method, path, init) {
    const url = new URL(path, "http://console.test");
    const [, , , id, action] = url.pathname.split("/");
    const route = !id ? "create" : action === "content" ? "chunk" : action === "complete" || action === "deliver" ? action
      : method === "DELETE" ? "delete" : "status";
    calls.push({ route, method, id, offset: url.searchParams.get("offset"), headers: init.headers, body: init.body });
    const at = failures.findIndex((failure) => failure.route === route);
    if (at >= 0) {
      const [failure] = failures.splice(at, 1);
      if (failure.network) throw new TypeError("offline");
      if (failure.apply) files.get(id).received += failure.apply;
      return json(failure.status, failure.body);
    }
    if (route === "create") {
      const body = JSON.parse(init.body);
      serial += 1;
      const next = `00000000-0000-4000-8000-${String(serial).padStart(12, "0")}`;
      const direct = body.direct === true && adopt && machine.startsWith("child:");
      files.set(next, { ...body, direct, received: 0, state: "receiving", chunks: [] });
      return json(200, {
        id: next, name: body.name, chunk_bytes: chunkBytes, received: 0, machine,
        ...(body.direct === undefined ? {} : { direct }),
      });
    }
    const file = files.get(id);
    if (!file) return gone();
    if (route === "delete") {
      files.delete(id);
      return json(204);
    }
    const child = machine.startsWith("child:");
    if (route === "status") {
      const delivery = child ? { sent: file.sent ?? 0, failure: file.failure ?? null } : null;
      return json(200, { id, name: file.name, size: file.size, state: file.state, received: file.received, delivery });
    }
    if (route === "deliver") {
      if (file.direct) return json(409, { detail: "The Host does not have this file." });
      Object.assign(file, { state: "delivering", sent: 0, failure: null });
      return json(202, { state: "delivering" });
    }
    if (route === "complete" && file.direct) {
      Object.assign(file, { adopted: JSON.parse(init.body), state: "delivering" });
      return json(200, { sha256: file.adopted.sha256, state: file.state });
    }
    if (route === "chunk" && file.direct) return json(409, { detail: "This file is placed by the desktop app." });
    if (route === "complete") {
      if (file.received !== file.size) return json(409, { detail: "The upload is not finished.", received: file.received });
      file.state = child ? "delivering" : "ready";
      return json(200, { sha256: "00", state: file.state });
    }
    const offset = Number(url.searchParams.get("offset"));
    if (offset !== file.received) return json(409, { detail: "The upload position does not match.", received: file.received });
    file.chunks.push(await init.body.text());
    file.received += init.body.size;
    return json(200, { received: file.received });
  }

  const server = {
    files, calls,
    routes: (route) => calls.filter((call) => call.route === route),
    /** 次の `route` の要求への応答を差し込む。`{status, body}` か `{network: true}`。`apply` は受け取った量を進める。 */
    fail(route, failure) { failures.push({ route, ...failure }); },
    /** `route` の応答を止める。戻り値を呼ぶと流れる。 */
    hold(route) {
      let release;
      const gate = new Promise((resolve) => { release = resolve; });
      held = { route, gate };
      return () => {
        held = null;
        release();
      };
    },
    fetch: async (path, init) => {
      const [, , segment] = String(path).split(/[/?]/);
      if (segment !== "files") throw new Error(`unexpected fetch: ${init.method} ${path}`);
      const waiting = held;
      if (waiting && new RegExp({ create: "/files$", chunk: "/content\\?", complete: "/complete$", status: "/files/[^/]+$" }[waiting.route]).test(path)) {
        await new Promise((resolve, reject) => {
          void waiting.gate.then(resolve);
          init.signal?.addEventListener("abort", () => reject(Object.assign(new Error("aborted"), { name: "AbortError" })), { once: true });
        });
      }
      return handle(init.method, path, init);
    },
  };
  return server;
}

/** ブラウザの File の代わり。Node の Blob (size / slice / text) に名前を付ける。 */
export function fakeFile(name, content, type = "") {
  return Object.assign(new Blob([content], { type }), { name });
}
