// Background tasks の Agents と Commands で共通の行 (状態の点・名前・経過時間・状態の札・停止) と、停止の操作。

import { dot, statusChip } from "../../components/badge.js";
import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";

const STATE_META = Object.freeze({
  running: Object.freeze({ tone: "ring-positive", label: t("Running") }),
  approval: Object.freeze({ tone: "warning", label: t("Approval") }),
  completed: Object.freeze({ tone: "positive", label: t("Completed") }),
  failed: Object.freeze({ tone: "negative", label: t("Failed") }),
  cancelled: Object.freeze({ tone: "", label: t("Cancelled") }),
});

/**
 * 1 件の行。`name` は名前の要素 (文字かリンク)、`stop` は停止のボタン (無ければ null)、`details` は見出しの下に出すもの。
 */
export function taskRow({ state, name, nameTitle = null, elapsed, stop = null, details = [] }) {
  const meta = STATE_META[state] || STATE_META.running;
  return el("li", { class: `chat-agent-row is-${state}` },
    el("div", { class: "chat-agent-head" },
      el("span", { class: "chat-agent-name", title: nameTitle }, dot(meta.tone), name),
      el("span", { class: "chat-agent-elapsed mono small muted" }, elapsed),
      el("span", { class: "chat-agent-actions" },
        state !== "running" ? statusChip({ tone: meta.tone, label: meta.label }) : null,
        stop)),
    details);
}

/**
 * 行の停止の操作。頼んでいる間はボタンを無効にし、失敗したら理由を覚えて押し直せるようにする。
 * `onStop(id)` は停止を頼む。`redraw()` は失敗したあとに行を描き直す。
 */
export function createStopControl({ onStop, fallbackError, redraw }) {
  const stopping = new Set();
  const errors = new Map();

  function button(id, name) {
    const label = (busy) => `${busy ? t("Stopping") : t("Stop")} ${name}`;
    const busy = stopping.has(id);
    const node = el("button", {
      type: "button", class: "btn btn-sm btn-quiet-danger chat-agent-stop", disabled: busy,
      "aria-label": label(busy), title: label(busy),
      onclick: async () => {
        if (!id || stopping.has(id)) return;
        stopping.add(id);
        errors.delete(id);
        node.disabled = true;
        node.setAttribute("aria-label", label(true));
        node.setAttribute("title", label(true));
        try {
          await onStop?.(id);
        } catch (err) {
          stopping.delete(id);
          errors.set(id, err?.message || fallbackError);
          redraw();
        }
      },
    }, icon("stop", { size: 16 }));
    return node;
  }

  return {
    button,
    isStopping: (id) => stopping.has(id),
    error: (id) => errors.get(id) || null,
    forget(id) {
      stopping.delete(id);
      errors.delete(id);
    },
    clear() {
      stopping.clear();
      errors.clear();
    },
  };
}
