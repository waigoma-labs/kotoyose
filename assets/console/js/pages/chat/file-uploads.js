// ファイル添付の upload を進める。下書きと同じくこのタブの間だけ生き、画面や会話を移っても続く。
// upload は `{ state, source, target, sent }` の入れ物で、下書きの写しも同じ入れ物を指す (どこから見ても進み具合が同じ)。
// `source` はブラウザの File (履歴から戻した札には無い)、`sent` は送信かキューが受け付けたあと (もう DELETE しない)。
// 運び方は 2 つ: Host への分割送り (`sendThroughHost`) と、デスクトップアプリによる直接の複写 (`sendThroughApp`)。
// `direct` は今の行が直接渡し (Host に中身が無い)、`noDirect` は Retry か失敗のあと (以後は Host 経由)。
// `viaHost` は直接渡しから Host 経由に切り替えた札 (札に注記を出す)。Retry しても Host 経由のままなので残し、送り先の変更で消える。

import { api } from "../../core/api.js";
import { canPlaceFiles, placeFile } from "../../core/desktop-bridge.js";
import { t } from "../../core/i18n.js";
import { keepsUnsaved } from "../../core/unsaved.js";
import { childName, needsReattach, uploadEvent, uploadFailure, uploadState, GONE_TEXT } from "./file-attachment-model.js";

const MAX_ACTIVE = 3;
const DEFAULT_CHUNK_BYTES = 4 * 1024 * 1024;
const NETWORK_DELAYS_MS = [1000, 2000, 4000];
const WAIT_LIMIT_MS = 10_000;
const WAIT_TOTAL_MS = 120_000; // 429 を待つ合計の上限。過ぎたら Host の文と Retry を出す。
const MAX_CONFLICTS = 5;
const POLL_MS = 1000;
const IDLE_POLL_MS = 5000; // 画面が隠れているか、札を出す入力欄が無いとき。

const jobs = new WeakMap(); // upload → { controller }。差し替わった古い進行は何もせず終わる。
const pending = [];
const listeners = new Set();
const running = new Set(); // 進行中の job。同時数の上限はここで数える。
const following = new Set(); // Child への転送を見ている upload (上限の枠は使わない)。
let sleep = abortableSleep;

keepsUnsaved(() => running.size > 0 || pending.length > 0);

function abortableSleep(ms, signal) {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, ms);
    signal?.addEventListener?.("abort", () => {
      clearTimeout(timer);
      resolve();
    }, { once: true });
  });
}

/** upload が変わるたびに呼ぶ。戻り値で解除する。 */
export function subscribeUploads(listener) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function apply(upload, event) {
  const next = uploadEvent(upload.state, event);
  if (next === upload.state) return;
  upload.state = next;
  for (const listener of [...listeners]) listener(upload);
}

/** `source` (File) を `target` (`uploadTarget` の値) へ送り始める。 */
export function createUpload(source, target) {
  const upload = {
    state: uploadState({ size: source.size, machine: target.machine }),
    source, target, chunkBytes: DEFAULT_CHUNK_BYTES, sent: false,
  };
  schedule(upload);
  return upload;
}

/** 失敗した upload をやり直す。受け取り先があれば Host の受け取った位置から、無ければ今の `target` へ最初から。 */
export function retryUpload(upload, target) {
  if (upload.state.failure?.kind === "deliver") {
    void redeliver(upload);
    return;
  }
  if (!upload.source) return;
  upload.noDirect = true;
  const fresh = upload.state.id === null;
  if (fresh) upload.target = target;
  apply(upload, { type: "restart", fresh, machine: target.machine });
  schedule(upload);
}

/** 今の `target` へ最初から添付し直す (別の機械へ切り替えた、または Host から消えた)。 */
export function reattachUpload(upload, target) {
  if (!upload.source) return;
  stop(upload);
  removeRemote(upload);
  // 前の機械で直接渡せなかったことは、別の機械には当てはまらない。
  if (target.machine !== upload.target.machine) {
    upload.noDirect = false;
    upload.viaHost = false;
  }
  upload.target = target;
  upload.sent = false;
  upload.direct = false;
  apply(upload, { type: "restart", fresh: true, machine: target.machine });
  schedule(upload);
}

/** 取り消す。送信前のものは Host からも消す。 */
export function discardUpload(upload) {
  stop(upload);
  removeRemote(upload);
}

/** Host にまだあるかを確かめ、無ければ札を「添付し直し」にする。 */
export async function verifyUpload(upload) {
  const { id } = upload.state;
  if (!id) return;
  try {
    const status = await api.fileStatus(id);
    // まだ置き終えていない (または置けなかった) ものは、札を Host の状態に合わせて続きを見る。
    if (upload.state.id === id && (status?.state === "delivering" || status?.state === "failed")) {
      stop(upload);
      const job = { controller: new AbortController() };
      jobs.set(upload, job);
      if (!applyStatus(upload, status)) void followDelivery(upload, job);
    }
  } catch (err) {
    if (err?.status === 404 && upload.state.id === id) apply(upload, { type: "failed", kind: "gone", message: GONE_TEXT });
  }
}

function deleteRemote(id) {
  // 消せなくても、Host が期限で消す。会話に付いたもの (409) は残すのが正しい。
  void Promise.resolve().then(() => api.deleteFile(id)).catch(() => {});
}

function removeRemote(upload) {
  if (upload.state.id && !upload.sent) deleteRemote(upload.state.id);
}

function stop(upload) {
  jobs.get(upload)?.controller.abort();
  jobs.delete(upload);
  following.delete(upload);
  const at = pending.indexOf(upload);
  if (at >= 0) pending.splice(at, 1);
}

function schedule(upload) {
  stop(upload);
  jobs.set(upload, { controller: new AbortController() });
  pending.push(upload);
  pump();
  if (pending.includes(upload)) apply(upload, { type: "waiting" });
}

function pump() {
  while (running.size < MAX_ACTIVE && pending.length) {
    const upload = pending.shift();
    const job = jobs.get(upload);
    running.add(job);
    void sendThroughHost(upload, job).finally(() => {
      running.delete(job);
      pump();
    });
  }
}

/** 直接渡しの行で、手元の File から送り直せるか (受け付けられた送信の分は触らない)。 */
const canFallBack = (upload) => Boolean(upload.direct && upload.source && !upload.sent);

/** 直接渡しをやめて、同じ札を Host 経由で最初から送る。利用者には失敗を見せない。 */
function fallBack(upload) {
  stop(upload);
  removeRemote(upload);
  upload.direct = false;
  upload.noDirect = true;
  upload.viaHost = true;
  apply(upload, { type: "restart", fresh: true, machine: upload.target.machine });
  schedule(upload);
}

/** Host の状態 (`GET /admin/files/{id}`) を札に写す。転送の決着が付いたら true。 */
function applyStatus(upload, status) {
  if (status.state === "ready") apply(upload, { type: "ready" });
  else if (status.state === "failed") {
    const failure = status.delivery?.failure;
    if (canFallBack(upload)) fallBack(upload);
    else {
      apply(upload, {
        type: "failed", kind: needsReattach(failure?.reason) ? "gone" : "deliver",
        message: failure?.message ?? t("The file could not be sent."),
      });
    }
  } else {
    apply(upload, { type: "delivering", sent: status.delivery?.sent ?? 0 });
    return false;
  }
  return true;
}

/** Child への転送が終わるまで確かめる。札が外される (`stop`) とやめる。 */
async function followDelivery(upload, job) {
  const { signal } = job.controller;
  const stale = () => jobs.get(upload) !== job;
  following.add(upload);
  while (!stale()) {
    const idle = !listeners.size || upload.state.waiting || globalThis.document?.visibilityState === "hidden";
    await sleep(idle ? IDLE_POLL_MS : POLL_MS, signal);
    if (stale()) return;
    try {
      const status = await api.fileStatus(upload.state.id);
      if (stale()) return;
      if (applyStatus(upload, status)) break;
    } catch (err) {
      if (stale()) return;
      if (err?.status === 404) {
        if (canFallBack(upload)) fallBack(upload);
        else apply(upload, { type: "failed", kind: "gone", message: GONE_TEXT });
        break;
      }
      // 応答が無い間も転送は Host で進むので、間を延ばして聞き直す。
      apply(upload, { type: "waiting" });
    }
  }
  following.delete(upload);
}

/** 失敗した転送を、Host にある実体から送り直す。 */
async function redeliver(upload) {
  stop(upload);
  const job = { controller: new AbortController() };
  jobs.set(upload, job);
  apply(upload, { type: "delivering", sent: 0 });
  try {
    const result = await api.deliverFile(upload.state.id);
    if (jobs.get(upload) !== job) return;
    if (result?.state === "ready") apply(upload, { type: "ready" });
    else void followDelivery(upload, job);
  } catch (err) {
    if (jobs.get(upload) !== job) return;
    // 409: Host に実体が無い。付け直すしかない。
    const gone = err?.status === 409 || err?.status === 404;
    apply(upload, { type: "failed", kind: gone ? "gone" : "deliver", message: gone ? GONE_TEXT : err?.message });
  }
}

/**
 * アプリに `File` を Child の受け取り場へ置かせる (塊の送りの代わり)。Host は中身を持たないので、置けない・
 * `complete` が通らないときは、行を捨てて Host 経由にする。進みは同じ `progress` で伝える。
 */
async function sendThroughApp(upload, job) {
  const { signal } = job.controller;
  const stale = () => jobs.get(upload) !== job;
  const { id } = upload.state;
  const copy = await placeFile(id, upload.source, {
    signal, wait: sleep, onProgress: (sent) => apply(upload, { type: "progress", sent }),
  });
  if (stale()) return;
  if (!copy) {
    fallBack(upload);
    return;
  }
  try {
    const done = await api.completeFile(id, copy);
    if (stale()) return;
    if (done?.state === "ready") apply(upload, { type: "ready" });
    else if (done?.state === "delivering") {
      apply(upload, { type: "delivering", sent: 0 });
      void followDelivery(upload, job);
    } else fallBack(upload);
  } catch {
    if (!stale()) fallBack(upload);
  }
}

/**
 * Host への分割 upload。進みは `apply` の出来事で伝える (別の運び方もこの出来事を流す)。
 * 受け取り先を作る → 塊を順に送る → 完了、の 1 歩ずつを繰り返し、失敗は `uploadFailure` の指示に従う。
 * Child 宛ては完了のあと転送が続くので、枠を空けて `followDelivery` に任せる。
 * デスクトップアプリから Child へ送るときは、受け取り先を `direct` で作り、Host が認めたら `sendThroughApp` に渡す。
 */
async function sendThroughHost(upload, job) {
  const { signal } = job.controller;
  const stale = () => jobs.get(upload) !== job;
  let offset = upload.state.sent;
  // 受け取り先が既にあるときは、Host がどこまで受け取ったかを先に聞く。
  let ask = upload.state.id !== null;
  let networkTries = 0;
  let waits = 0;
  let waited = 0;
  let conflicts = 0;
  while (!stale()) {
    try {
      const { id } = upload.state;
      if (id === null) {
        if (!upload.target.body) throw new Error(t("Choose a model and a place, then retry."));
        const { name, size } = upload.source;
        const direct = !upload.noDirect && childName(upload.target.machine) !== null && canPlaceFiles();
        upload.direct = false;
        // 途中で取り消しても id が分かるように、この要求は打ち切らない。
        const created = await api.createFile({ name, size, ...upload.target.body, ...(direct ? { direct: true } : {}) });
        if (stale()) {
          deleteRemote(created.id);
          return;
        }
        upload.chunkBytes = created.chunk_bytes > 0 ? created.chunk_bytes : DEFAULT_CHUNK_BYTES;
        offset = created.received ?? 0;
        networkTries = 0;
        waits = 0;
        waited = 0;
        apply(upload, { type: "started", id: created.id, machine: created.machine });
        if (direct && created.direct === true) {
          upload.direct = true;
          await sendThroughApp(upload, job);
          return;
        }
      } else if (ask) {
        const status = await api.fileStatus(id);
        if (stale()) return;
        if (status.state === "ready" || status.state === "delivering" || status.state === "failed") {
          if (!applyStatus(upload, status)) void followDelivery(upload, job);
          return;
        }
        offset = status.received;
        ask = false;
        apply(upload, { type: "progress", sent: offset });
      } else if (offset < upload.source.size) {
        const chunk = upload.source.slice(offset, offset + upload.chunkBytes);
        const { received } = await api.putFileContent(id, offset, chunk, { signal });
        if (stale()) return;
        offset = received;
        // 回数を戻すのは、進んだときだけ (位置を聞けても塊が送れないなら、いつかは諦める)。
        networkTries = 0;
        waits = 0;
        waited = 0;
        conflicts = 0;
        apply(upload, { type: "progress", sent: offset });
      } else {
        const done = await api.completeFile(id);
        if (stale()) return;
        if (done?.state === "delivering") {
          apply(upload, { type: "delivering", sent: 0 });
          void followDelivery(upload, job);
          return;
        }
        if (done?.state && done.state !== "ready") throw new Error(t("The Host did not finish preparing this file."));
        apply(upload, { type: "ready" });
        return;
      }
    } catch (err) {
      if (stale()) return;
      const failure = uploadFailure(err, upload.state.id !== null);
      if (failure.action === "wait" && waited < WAIT_TOTAL_MS) {
        apply(upload, { type: "waiting" });
        const delay = Math.min(1000 * 2 ** waits++, WAIT_LIMIT_MS);
        waited += delay;
        await sleep(delay, signal);
      } else if (failure.action === "resume" && conflicts++ < MAX_CONFLICTS) {
        offset = failure.received;
        apply(upload, { type: "progress", sent: offset });
      } else if (failure.action === "network" && networkTries < NETWORK_DELAYS_MS.length) {
        apply(upload, { type: "waiting" });
        await sleep(NETWORK_DELAYS_MS[networkTries++], signal);
        ask = upload.state.id !== null;
      } else {
        apply(upload, {
          type: "failed", kind: failure.action === "gone" ? "gone" : "retry",
          message: failure.message ?? err?.message ?? t("Upload failed"),
        });
        return;
      }
    }
  }
}

export function _resetForTest({ sleep: replacement = abortableSleep } = {}) {
  for (const upload of [...pending, ...following]) stop(upload);
  listeners.clear();
  running.clear();
  sleep = replacement;
}
