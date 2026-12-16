import { test } from "node:test";
import assert from "node:assert/strict";
import { dividerModel, forkFields, legacyHandoff } from "./handoff-divider-model.js";

test("record labels and carried counts", () => {
  assert.deepEqual(dividerModel({ from: "Claude", to: "Codex", turns_included: 12, file: "transcript.md" }),
    { label: "Claude → Codex · 12 turns carried", from: "Claude", to: "Codex", countText: "12 turns carried", file: "transcript.md", tail: null });
  assert.equal(dividerModel({ from: "A", to: "B", turns_included: 1 }).label, "A → B · 1 turn carried");
});

test("legacy prefix is split for display and ordinary messages are untouched", () => {
  assert.equal(legacyHandoff("ordinary text", "B"), null);
  assert.deepEqual(legacyHandoff("Previous conversation:\nUser: One\nAssistant: Reply\n\nUser: Two\nAssistant: Done\n\nNew request", "B"),
    { prompt: "New request", record: { from: "Previous model", to: "B", turns_included: 2,
      tail: "User: One\nAssistant: Reply\n\nUser: Two\nAssistant: Done" } });
});

test("keeps multi-paragraph answers and leaves messages without an Assistant marker intact", () => {
  const tail = "User: Question\nAssistant: Paragraph one\n\nParagraph two";
  assert.equal(legacyHandoff(`Previous conversation:\n${tail}\n\nNext`, "B").record.tail, tail);
  assert.equal(legacyHandoff("Previous conversation:\nUser: Question\n\nNext", "B"), null);
});

test("fork fields preserve the preview selection", () => {
  assert.deepEqual(forkFields({ model: "B" }, {
    source_conversation_key: "source", source_provider: "claude", source_runtime_session_id: "runtime",
  }), { model: "B", handoff: {
    source_session: "source", source_provider: "claude", source_runtime_session_id: "runtime",
  } });
});

test("the handoff consent is added to the request only when given", async () => {
  const { withHandoffConsent } = await import("./handoff-divider-model.js");
  const fields = { model: "m", selection: { approval: "full" } };
  assert.equal(withHandoffConsent(fields, false), fields);
  assert.deepEqual(withHandoffConsent(fields, true).selection, { approval: "full", allow_training_handoff: true });
  assert.equal(fields.selection.allow_training_handoff, undefined);
});

test("a rewind record without a cut is labelled as a fork", () => {
  const rewound = dividerModel({ kind: "rewind", cut_preview: "Try again", turns_total: 2 });
  assert.equal(rewound.label, '↺ Rewound from "Try again" · 2 turns kept');
  assert.equal(rewound.fork, false);
  const forked = dividerModel({ kind: "rewind", cut_before: null, cut_preview: null, turns_total: 3 });
  assert.equal(forked.label, "⑂ Forked · 3 turns kept");
  assert.equal(forked.fork, true);
  assert.equal(dividerModel({ kind: "rewind", mode: "handoff", turns_total: 1, kept_truncated: true }).label,
    "⑂ Forked · 1 turn carried · history truncated");
});

test("the native import banner is shown only when the server says the fork is native", async () => {
  const { nativeImportBanner } = await import("./handoff-divider-model.js");
  assert.equal(nativeImportBanner({ native: false, handoff_turns_total: 3 }), null);
  assert.equal(nativeImportBanner({}), null);
  assert.equal(nativeImportBanner(null), null);
  assert.equal(nativeImportBanner({ native: "yes" }), null);
  const banner = nativeImportBanner({ native: true });
  assert.match(banner.summary, /continues it in a new conversation with its full context/);
  assert.match(banner.detail, /not modified/);
});
