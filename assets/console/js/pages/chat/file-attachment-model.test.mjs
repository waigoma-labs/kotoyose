import assert from "node:assert/strict";
import { test } from "node:test";
import {
  attachmentRoute, fileCard, fileRefusal, filesBlockedReason, GONE_TEXT, MAX_FILES_PER_MESSAGE, percent, PHASE, PROXY_TEXT, REFUSAL, savedFileItem, uploadEvent, uploadFailure, uploadState, uploadTarget, fileIds, isRefusal, mergeReturned,
  viaHostNote, VIA_HOST_TEXT, VIA_HOST_TITLE,
} from "./file-attachment-model.js";

const KIB = 1024;
const MIB = 1024 * 1024;

test("routing: images up to 20 MiB and texts up to 256 KiB (512 KiB together) stay inline, the rest become files", () => {
  const route = (type, size, textBytes = 0) => attachmentRoute({ type, size }, textBytes);
  for (const type of ["image/png", "image/jpeg", "image/gif", "image/webp"]) {
    assert.equal(route(type, 20 * MIB), "image", type);
    assert.equal(route(type, 20 * MIB + 1), "file", type);
  }
  // An image is not counted against the text total.
  assert.equal(route("image/png", MIB, 512 * KIB), "image");
  assert.equal(route("text/plain", 256 * KIB), "text");
  assert.equal(route("text/plain", 256 * KIB + 1), "file");
  assert.equal(route("", 100 * KIB, 412 * KIB), "text");
  assert.equal(route("", 100 * KIB, 412 * KIB + 1), "file");
  assert.equal(route("video/mp4", 0), "text", "an empty file is read like before");
  assert.equal(route("image/svg+xml", KIB), "text", "only the four image types are images");
});

const state = (events, base = { size: 100, machine: "host" }) => events.reduce(uploadEvent, uploadState(base));

test("state: uploading, delivering, ready and failed move only by events", () => {
  let now = state([]);
  assert.equal(now.phase, PHASE.uploading);
  now = uploadEvent(now, { type: "started", id: "a", machine: "host" });
  now = uploadEvent(now, { type: "progress", sent: 40 });
  assert.deepEqual([now.id, now.sent, percent(now)], ["a", 40, 40]);
  now = uploadEvent(now, { type: "waiting" });
  assert.equal(now.waiting, true);
  assert.equal(uploadEvent(now, { type: "waiting" }), now, "no change, no new state");
  now = uploadEvent(now, { type: "delivering", sent: 10 });
  assert.deepEqual([now.phase, now.sent, now.waiting], [PHASE.delivering, 10, false]);
  now = uploadEvent(now, { type: "failed", kind: "retry", message: "boom" });
  assert.deepEqual([now.phase, now.failure.message], [PHASE.failed, "boom"]);
  const resumed = uploadEvent(now, { type: "restart", fresh: false });
  assert.deepEqual([resumed.phase, resumed.id, resumed.sent, resumed.failure], [PHASE.uploading, "a", 10, null]);
  const again = uploadEvent(now, { type: "restart", fresh: true, machine: "child:win" });
  assert.deepEqual([again.id, again.sent, again.machine], [null, 0, "child:win"]);
  assert.equal(state([{ type: "ready" }]).sent, 100);
});

test("percent: an empty file is 100% only once ready; progress never passes the size", () => {
  const empty = { size: 0, machine: null };
  assert.equal(percent(state([], empty)), 0);
  assert.equal(percent(state([{ type: "ready" }], empty)), 100);
  assert.equal(state([{ type: "progress", sent: 500 }]).sent, 100);
});

test("failures: 429 waits, 409 resumes at received, 404 asks to attach again, a bodiless 413 blames the proxy", () => {
  const failure = (status, data = null, message = `Request failed (${status})`) => uploadFailure({ status, data, message }, true);
  assert.deepEqual(failure(429), { action: "wait" });
  assert.deepEqual(failure(409, { received: 7 }), { action: "resume", received: 7 });
  assert.equal(failure(409, { detail: "other" }, "other").action, "failed");
  assert.deepEqual(failure(404), { action: "gone", message: GONE_TEXT });
  assert.deepEqual(uploadFailure({ status: 404, message: "Unknown place." }, false), { action: "failed", message: "Unknown place." },
    "a 404 before the upload exists is about something else");
  assert.equal(failure(0, null, "Could not reach the server.").action, "network");
  assert.deepEqual(failure(413), { action: "failed", message: PROXY_TEXT });
  assert.deepEqual(failure(413, { detail: "too big" }, "too big"), { action: "failed", message: "too big" });
  assert.deepEqual(failure(422, { detail: "not for a Child" }, "not for a Child"), { action: "failed", message: "not for a Child" });
});

test("refusal mirrors the server: openai never, training_allowed needs consent and a folder, unknown cannot consent", () => {
  const host = { onHost: true, consent: false, hasFolder: true };
  const api = { uses_workspace: true, data_policy: "training_allowed", workspace_consent: true };
  assert.equal(fileRefusal({ uses_workspace: false, data_policy: "no_training" }, host), REFUSAL.noTools);
  assert.equal(fileRefusal({ uses_workspace: false }, { ...host, onHost: false }), REFUSAL.noTools);
  assert.equal(fileRefusal({ uses_workspace: true, data_policy: "no_training" }, host), null);
  assert.equal(fileRefusal(api, host), REFUSAL.consentNeeded);
  assert.equal(fileRefusal(api, { ...host, consent: true }), null);
  assert.equal(fileRefusal(api, { ...host, consent: true, hasFolder: false }), REFUSAL.chooseFolder);
  assert.equal(fileRefusal({ ...api, workspace_consent: false }, { ...host, consent: true }), REFUSAL.consentUnavailable);
  assert.equal(fileRefusal({ uses_workspace: true, data_policy: "unknown" }, host), REFUSAL.consentUnavailable);
  // A combo (no traits) is the Host's to judge.
  assert.equal(fileRefusal(null, host), null);
});

test("target: an alias is sent as alias, a model as its place, with the machine when the screen knows it", () => {
  const catalog = { places: [{ name: "local", on: "host" }, { name: "win", on: "child:win" }] };
  assert.deepEqual(uploadTarget({ mode: "compose", place: "local" }, catalog), { body: { place: "local" }, machine: "host" });
  assert.deepEqual(uploadTarget({ mode: "alias", alias: "w", place: "win" }, catalog), { body: { alias: "w" }, machine: "child:win" });
  assert.deepEqual(uploadTarget({ mode: "alias", alias: "combo", place: null }, catalog), { body: { alias: "combo" }, machine: null });
  assert.deepEqual(uploadTarget({ mode: "compose", place: null }, catalog), { body: null, machine: null });
});

test("card: progress while sending, the reason when it fails, attach again on another machine", () => {
  const current = { machine: "host", hasSource: true };
  const sending = state([{ type: "started", id: "a" }, { type: "progress", sent: 25 }]);
  assert.deepEqual(fileCard(sending, current), { status: "Uploading 25%", reason: "", action: "", progress: 25 });
  assert.equal(fileCard(uploadEvent(sending, { type: "delivering", sent: 50 }), current).status, "Sending 50%");
  assert.equal(fileCard(uploadEvent(sending, { type: "waiting" }), current).status, "Waiting…");
  const ready = state([{ type: "ready" }]);
  assert.deepEqual(fileCard(ready, current), { status: "", reason: "", action: "", progress: null });
  const failed = state([{ type: "failed", kind: "retry", message: "No Child yet." }]);
  assert.deepEqual(fileCard(failed, current), { status: "Failed", reason: "No Child yet.", action: "retry", progress: null });
  const gone = state([{ type: "failed", kind: "gone", message: GONE_TEXT }]);
  assert.equal(fileCard(gone, current).action, "reattach");
  assert.equal(fileCard(gone, { ...current, hasSource: false }).action, "");
  const moved = fileCard(ready, { machine: "child:win", hasSource: true });
  assert.deepEqual([moved.status, moved.action], ["", "reattach"]);
  assert.equal(fileCard(ready, { machine: "child:win", hasSource: false }).status, "Attach again");
  assert.match(fileCard(ready, { machine: "child:win", hasSource: false }).reason, /Remove it and attach the file again/);
  // Switching back makes the same card usable again; an unknown machine moves nothing.
  assert.equal(fileCard(ready, current).status, "");
  assert.equal(fileCard(ready, { ...current, machine: null }).status, "");
});

test("via Host note: a card that fell back to the Host shows it while it goes and after; a failure's text wins", () => {
  const sending = state([{ type: "progress", sent: 40 }]);
  assert.equal(VIA_HOST_TEXT, "Sent through the Host");
  assert.equal(VIA_HOST_TITLE, "Direct transfer was not available, so this file goes through the Host.");
  assert.equal(viaHostNote(sending, true), VIA_HOST_TEXT);
  assert.equal(viaHostNote(state([{ type: "ready" }]), true), VIA_HOST_TEXT);
  assert.equal(viaHostNote(state([{ type: "delivering", sent: 10 }]), true), VIA_HOST_TEXT);
  assert.equal(viaHostNote(sending, false), "", "a file that never tried a direct transfer shows nothing");
  assert.equal(viaHostNote(sending, undefined), "");
  assert.equal(viaHostNote(state([{ type: "failed", kind: "retry", message: "boom" }]), true), "");
});

test("blocked: files hold Send until every one is ready, on this machine, at most ten, for a model that takes them", () => {
  const item = (events) => ({ kind: "file", name: "a", size: 100, upload: { state: state(events) } });
  const ready = item([{ type: "ready" }]);
  const current = { machine: "host", refusal: null };
  assert.equal(filesBlockedReason([{ kind: "text" }], { ...current, refusal: "no" }), "", "text and images are not judged here");
  assert.equal(filesBlockedReason([ready], current), "");
  assert.equal(filesBlockedReason([ready, item([])], current), "a file is still uploading");
  assert.equal(filesBlockedReason([item([{ type: "failed", kind: "retry", message: "x" }])], current), "a file could not be attached");
  assert.equal(filesBlockedReason([ready], { ...current, machine: "child:win" }), "a file needs to be attached again");
  assert.equal(filesBlockedReason([ready], { ...current, refusal: REFUSAL.noTools }), "the selected model cannot take these files");
  const many = Array.from({ length: MAX_FILES_PER_MESSAGE + 1 }, () => ready);
  assert.match(filesBlockedReason(many, current), /at most 10 files/);
});

test("a file read back from history is ready, linked (never deleted) and has no local copy", () => {
  const item = savedFileItem({ id: "x", name: "a.zip", size: 9, machine: "host" });
  assert.deepEqual([item.kind, item.upload.state.phase, item.upload.state.id, item.upload.sent, item.upload.source],
    ["file", PHASE.ready, "x", true, null]);
});

test("a card without an id is never silently left out of `files`", () => {
  const item = { kind: "file", name: "a.zip", upload: { state: uploadState({ size: 1 }) } };
  assert.throws(() => fileIds([item]), /a\.zip has not finished uploading/);
});

test("only a failure the Host answered counts as a refusal", () => {
  assert.equal(isRefusal(422, {}), true);
  assert.equal(isRefusal(503, null), true);
  assert.equal(isRefusal(502, { detail: "upstream" }), true);
  for (const status of [0, undefined, null]) assert.equal(isRefusal(status, null), false);
  for (const status of [502, 504]) assert.equal(isRefusal(status, null), false);
});

test("a returned message goes before what was typed since, without doubling it", () => {
  const sent = { text: "build", attachments: [] };
  const text = (typed) => mergeReturned({ text: typed, attachments: [] }, sent).text;
  assert.equal(text(""), "build");
  assert.equal(text("next"), "build\n\nnext");
  assert.equal(text("build"), "build");
  assert.equal(text("build\nmore"), "build\nmore");
  assert.equal(text("builder"), "build\n\nbuilder");
});

test("a Child's consent covers only the files: same table, no folder needed", () => {
  const api = { uses_workspace: true, data_policy: "training_allowed", workspace_consent: true };
  const child = { onHost: false, consent: false, hasFolder: false };
  assert.equal(fileRefusal(api, child), REFUSAL.filesConsentNeeded);
  assert.equal(fileRefusal(api, { ...child, consent: true }), null);
  assert.equal(fileRefusal({ ...api, workspace_consent: false }, { ...child, consent: true }), REFUSAL.consentUnavailable);
  assert.equal(fileRefusal({ ...api, data_policy: "unknown" }, child), REFUSAL.consentUnavailable);
  assert.equal(fileRefusal({ ...api, data_policy: "no_training" }, child), null);
  assert.equal(fileRefusal(null, child), null);
});

test("a delivery names its Child, and a failed one can be retried without the local File", () => {
  const sending = state([{ type: "delivering", sent: 40 }], { size: 100, machine: "child:win" });
  assert.equal(fileCard(sending, { machine: "child:win", hasSource: false }).status, "Sending to win… 40%");
  const failed = uploadEvent(sending, { type: "failed", kind: "deliver", message: "win is offline." });
  assert.deepEqual(fileCard(failed, { machine: "child:win", hasSource: false }),
    { status: "Failed", reason: "win is offline.", action: "retry", progress: null });
});
