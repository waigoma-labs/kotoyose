// The messages the Console sends to the desktop app: only fixed shapes, and only inside the app's window.

import assert from "node:assert/strict";
import { test } from "node:test";
import {
  attentionMessage,
  desktopToastEnabled,
  hasDesktopIpc,
  normalizeCounts,
  notifyMessage,
  NOTIFY_KINDS,
  NOTIFY_TITLES,
  postToDesktop,
} from "./desktop-bridge.js";

function withWindow(value, run) {
  const previous = globalThis.window;
  if (value === undefined) delete globalThis.window;
  else globalThis.window = value;
  try {
    return run();
  } finally {
    if (previous === undefined) delete globalThis.window;
    else globalThis.window = previous;
  }
}

test("no_window_ipc_means_no_app_and_nothing_is_sent", () => {
  withWindow(undefined, () => {
    assert.equal(hasDesktopIpc(), false);
    assert.equal(desktopToastEnabled(), false);
    assert.equal(postToDesktop({ type: "attention" }), false);
  });
  withWindow({}, () => assert.equal(hasDesktopIpc(), false));
});

test("post_sends_json_through_ipc_and_survives_a_throwing_ipc", () => {
  const sent = [];
  withWindow({ ipc: { postMessage: (text) => sent.push(text) } }, () => {
    assert.equal(postToDesktop({ type: "x", n: 1 }), true);
  });
  assert.deepEqual(sent, ['{"type":"x","n":1}']);
  withWindow({ ipc: { postMessage() { throw new Error("closed"); } } }, () => {
    assert.equal(postToDesktop({ type: "x" }), false);
  });
});

test("toast_is_the_apps_only_when_it_says_so", () => {
  const ipc = { postMessage() {} };
  withWindow({ ipc }, () => assert.equal(desktopToastEnabled(), false));
  withWindow({ ipc, kotoyoseDesktop: { version: "2.6.0", toast: false } }, () => assert.equal(desktopToastEnabled(), false));
  withWindow({ ipc, kotoyoseDesktop: { version: "2.6.0", toast: true } }, () => assert.equal(desktopToastEnabled(), true));
  // The marker alone, without a way to reach the app, is not enough.
  withWindow({ kotoyoseDesktop: { toast: true } }, () => assert.equal(desktopToastEnabled(), false));
});

test("counts_are_the_four_fields_clamped_to_what_the_app_accepts", () => {
  assert.deepEqual(
    normalizeCounts({ approvals: 1, questions: 2, unread: 3, total: 6, extra: "x" }),
    { approvals: 1, questions: 2, unread: 3, total: 6 },
  );
  assert.deepEqual(
    normalizeCounts({ approvals: -4, questions: "7", unread: Number.NaN, total: 5_000_000.9 }),
    { approvals: 0, questions: 7, unread: 0, total: 1_000_000 },
  );
  assert.equal(normalizeCounts(null), null);
  assert.equal(normalizeCounts("3"), null);
});

test("attention_message_has_exactly_the_apps_fields", () => {
  const counts = { approvals: 1, questions: 0, unread: 2, total: 3 };
  assert.deepEqual(attentionMessage(counts, 2), { type: "attention", counts, new_items: 2 });
  assert.equal(attentionMessage(counts, -1).new_items, 0);
  assert.equal(attentionMessage(counts).new_items, 0);
});

test("notify_message_carries_only_the_kind_text_and_the_conversation_to_open", () => {
  for (const kind of NOTIFY_KINDS) {
    const message = notifyMessage({ kind, conversationKey: "chat:abc", tag: `${kind}:1` });
    assert.deepEqual(message, {
      type: "notify",
      kind,
      title: NOTIFY_TITLES[kind],
      body: "",
      conversation_key: "chat:abc",
      tag: `${kind}:1`,
    });
  }
  assert.equal(notifyMessage({ kind: "other" }), null);
  assert.equal(notifyMessage({}), null);
  assert.deepEqual(Object.keys(notifyMessage({ kind: "failed" })), ["type", "kind", "title", "body"]);
});

test("notify_message_adds_a_cleaned_and_shortened_conversation_title", () => {
  const titled = (conversationTitle) => notifyMessage({ kind: "completed", conversationTitle }).conversation_title;
  assert.equal(titled("  Fix the build  "), "Fix the build");
  assert.equal(titled("a\nb\u0000"), "a b");
  assert.equal(Array.from(titled("😀".repeat(300))).length, 120);
  for (const none of [null, undefined, "", "   ", "\n", 7]) assert.equal(titled(none), undefined);
});

test("notify_message_leaves_out_a_key_or_tag_the_app_would_refuse", () => {
  const long = "k".repeat(513);
  const message = notifyMessage({ kind: "completed", conversationKey: long, tag: "a\nb" });
  assert.equal("conversation_key" in message, false);
  assert.equal("tag" in message, false);
  // Bytes, not characters: 200 three-byte characters are 600 bytes.
  assert.equal("conversation_key" in notifyMessage({ kind: "completed", conversationKey: "あ".repeat(200) }), false);
  assert.equal("conversation_key" in notifyMessage({ kind: "completed", conversationKey: "あ".repeat(170) }), true);
  assert.equal("tag" in notifyMessage({ kind: "completed", tag: "t".repeat(129) }), false);
  assert.equal("conversation_key" in notifyMessage({ kind: "completed", conversationKey: "" }), false);
});
