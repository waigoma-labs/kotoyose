// The usage of the selected model's subscription, next to its name. The numbers are those of the Dashboard's Quota.
import { api } from "../../core/api.js";
import { connectionPoller } from "../../core/connection-poll.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { renderQuotaRows } from "../../components/provider-quota.js";
import { quotaMeterModel, selectedConnection } from "./quota-model.js";

/** The server checks a subscription at most every 5 minutes, so asking it more often than this shows nothing new. */
const REREAD_MS = 60_000;

/**
 * @param {object} chat the chat page state
 * @param {{ bind: Function }} popups the popup owner of the composer row
 */
export function mountQuotaMeter(chat, popups) {
  const fill = el("span", { class: "chat-quota-fill" });
  const text = el("span", { class: "chat-quota-text", "aria-hidden": "true" });
  const button = el("button", {
    type: "button", class: "chat-quota-meter", "aria-haspopup": "dialog", "aria-expanded": "false",
  }, el("span", { class: "chat-quota-track", "aria-hidden": "true" }, fill), text);
  const node = el("div", { class: "chat-selection-slot chat-quota-slot", hidden: true }, button);
  let connections = [];
  let readAt = null;
  let readOf = null;
  let shown = "";

  const selected = () => selectedConnection(chat.selection, chat.catalog, chat.config);
  // A connection kept off the Dashboard still shows its usage here, where it is the one in use.
  const read = () => api.connections({ cached: true, quotaOf: selected() });
  const current = () => {
    const name = selected();
    return name ? connections.find(({ id }) => id === name) ?? null : null;
  };

  popups.bind(button, node, () => ({
    name: "quota", label: t("Quota"),
    build: () => {
      const connection = current();
      return {
        content: [
          el("p", { class: "chat-quota-title" }, t`Quota · ${connection?.id ?? ""}`),
          renderQuotaRows(connection?.state?.quota, { via: connection?.quota_from || connection?.state?.quota_via || null }),
          el("a", { class: "chat-menu-footer", href: "#/dashboard" }, t("Open Dashboard")),
        ],
      };
    },
  }));

  function draw() {
    const model = quotaMeterModel(current()?.state?.quota, chat.selection?.model);
    const next = JSON.stringify(model);
    if (next === shown) return;
    shown = next;
    node.hidden = !model;
    if (!model) return;
    button.className = `chat-quota-meter ${model.tone}`.trim();
    button.setAttribute("title", model.label);
    button.setAttribute("aria-label", model.label);
    fill.setAttribute("style", `width: ${model.percent}%`);
    text.textContent = `${model.short} ${model.percent}%`;
  }

  const poller = connectionPoller(node, {
    read,
    apply(response) {
      connections = response?.connections ?? [];
      draw();
    },
  });

  /** Called on every change of the selection and of the turn: redraws, and reads the numbers again when they are old. */
  function sync() {
    draw();
    const name = selected();
    if (chat.loadingSelection || !name) return;
    const now = Date.now();
    if (readAt !== null && readOf === name && now - readAt < REREAD_MS) return;
    readAt = now;
    readOf = name;
    // Without the numbers the meter is only absent; the Dashboard is where a failure is explained.
    read().then((response) => { if (selected() === name) poller.update(response); }, () => {});
  }
  return { node, sync, teardown: poller.teardown };
}
