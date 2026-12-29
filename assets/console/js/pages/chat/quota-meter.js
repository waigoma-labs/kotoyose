// The usage of the selected model's subscription, next to its name; its popup lists the other subscriptions too. The
// numbers are those of the Dashboard's Quota.
import { api } from "../../core/api.js";
import { connectionPoller } from "../../core/connection-poll.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { providerName } from "../../components/provider-names.js";
import { renderQuotaRows } from "../../components/provider-quota.js";
import { quotaGroups, quotaList, quotaMeterModel, selectedConnection } from "./quota-model.js";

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
  /** The meter's numbers; without any for the selection, it is there only to open the other subscriptions' usage. */
  const meter = () => {
    const name = selected();
    const quota = connections.find(({ id }) => id === name)?.state?.quota;
    return quotaMeterModel(quota, chat.selection?.model)
      ?? (quotaList(connections, name).length ? { percent: 0, tone: "", label: t("Quota") } : null);
  };

  popups.bind(button, node, () => ({
    name: "quota", label: t("Quota"),
    build: () => ({
      content: [
        el("div", { class: "chat-quota-list" }, quotaGroups(connections, selected()).map(({ provider, entries }) => el("section", {},
          el("h3", { class: "chat-quota-title" }, providerName(provider).product),
          entries.map((entry) => [
            el("div", { class: "chat-quota-connection" }, entry.id, entry.selected ? el("span", {}, t("In use")) : null),
            renderQuotaRows(entry.quota, { via: entry.via }),
          ])))),
        el("a", { class: "chat-menu-footer", href: "#/dashboard" }, t("Open Dashboard")),
      ],
    }),
  }));

  function draw() {
    const model = meter();
    const next = JSON.stringify(model);
    if (next === shown) return;
    shown = next;
    node.hidden = !model;
    if (!model) return;
    button.className = `chat-quota-meter ${model.tone}`.trim();
    button.setAttribute("title", model.label);
    button.setAttribute("aria-label", model.label);
    fill.setAttribute("style", `width: ${model.percent}%`);
    text.textContent = model.short ? `${model.short} ${model.percent}%` : model.label;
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
    if (chat.loadingSelection) return;
    const now = Date.now();
    if (readAt !== null && readOf === name && now - readAt < REREAD_MS) return;
    readAt = now;
    readOf = name;
    // Without the numbers the meter is only absent; the Dashboard is where a failure is explained.
    read().then((response) => { if (selected() === name) poller.update(response); }, () => {});
  }
  return { node, sync, teardown: poller.teardown };
}
