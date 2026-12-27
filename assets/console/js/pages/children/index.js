// Children: machines enrolled to this host. List with state, detail in a side peek, and the enrollment-code flow.

import { api, encodeSegment } from "../../core/api.js";
import { el, preservingFocus } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { statusChip } from "../../components/badge.js";
import { card } from "../../components/card.js";
import { confirmDialog } from "../../components/confirm.js";
import { listRow } from "../../components/list.js";
import { pageHeader } from "../../components/page.js";
import { openPeek } from "../../components/peek.js";
import { emptyState, errorState, loadingState } from "../../components/states.js";
import { childPresenceBadge } from "../../components/provider-badges.js";
import { childPeekBody, childPlatform, childState, mcpNames } from "./detail.js";
import { enrollmentCard } from "./enrollment.js";
import { childUpdatesCard } from "./updates.js";
import { appUpdate, applySummary, childCount, hasActiveUpdate, readyCount } from "./app-update-model.js";

const BACK = "#/children";
const POLL_MS = 1500;

export const childHash = (name) => `${BACK}/${encodeSegment(name)}`;

/** The presence chip of a child; falls back to the connection flags when the state is not one we know. */
export function childChip(child) {
  const presence = childPresenceBadge(childState(child), child.last_heartbeat);
  if (presence) return presence;
  if (child.revoked) return { tone: "negative", label: t("Revoked") };
  return child.connected ? { tone: "positive", label: t("Online") } : { tone: "warning", label: t("Disconnected") };
}

function childRow(child, selected) {
  const platform = childPlatform(child);
  return listRow({
    title: child.name,
    titleMono: true,
    sub: [platform, child.version || t("no hello")].filter(Boolean).join(" · "),
    chips: [...(child.adapters || []), ...mcpNames(child)],
    meta: [statusChip(appUpdate(child).chip), statusChip(childChip(child))],
    href: childHash(child.name),
    selected,
    className: "child-row",
  });
}

/** Under a row: what can be done about its app, how far it got, or why it cannot. Null when there is nothing to say. */
function updateDetail(child, { sending, onUpdate }) {
  const { percent, action, failure, note } = appUpdate(child);
  const parts = [];
  if (percent !== null) parts.push(el("progress", { max: "100", value: String(percent), "aria-label": t`${child.name} download` }));
  if (failure) parts.push(el("p", { class: "error" }, failure));
  if (action) {
    const button = el("button", { class: "btn btn-sm", type: "button", disabled: sending }, action);
    button.addEventListener("click", () => onUpdate(child.name));
    parts.push(button);
  }
  if (note) parts.push(el("p", { class: "hint" }, note));
  return parts.length ? el("div", { class: "row-detail child-update", "data-focus-key": child.name }, parts) : null;
}

export async function renderChildren(main, { refresh = async () => {}, rest = [] } = {}) {
  const selected = rest[0] || null;
  const list = el("div", { class: "page-stack" }, card({ title: t("Children"), flush: true, body: loadingState() }));
  main.append(
    pageHeader({
      title: t("Children"),
      subtitle: t("Machines enrolled to this host. Agents can run on them as child:<name>; the policy file stays on the child."),
    }),
    enrollmentCard(),
    list,
    childUpdatesCard(),
  );

  let children = null;
  let summary = "";
  let failure = "";
  let shown = "";
  let timer = null;
  let reads = 0;
  const sending = new Set();

  function draw() {
    const next = JSON.stringify([children, summary, failure, [...sending]]);
    if (next === shown) return;
    shown = next;
    const all = el("button", {
      class: "btn btn-sm", type: "button", disabled: !readyCount(children) || sending.size > 0,
    }, t("Update all"));
    all.addEventListener("click", updateAll);
    const rows = children.flatMap((child) => [
      childRow(child, child.name === selected),
      updateDetail(child, { sending: sending.size > 0, onUpdate: updateOne }),
    ]).filter(Boolean);
    const messages = summary || failure
      ? el("div", { class: "card-body" },
        summary ? el("p", { class: "hint", role: "status" }, summary) : null,
        failure ? el("p", { class: "error", role: "alert" }, failure) : null)
      : null;
    preservingFocus(list, () => list.replaceChildren(card({
      title: t("Children"),
      count: children.length,
      actions: children.length ? all : null,
      flush: true,
      ariaLabel: t("Children list"),
      body: el("div", {}, messages, children.length
        ? el("div", { class: "rows" }, rows)
        : emptyState(t("No children enrolled. Issue an enrollment code above, then enter it on the child."))),
    })));
  }

  async function load() {
    clearTimeout(timer);
    const read = ++reads;
    let found;
    let error = null;
    try {
      found = (await api.children()).children || [];
    } catch (caught) {
      error = caught;
    }
    // A newer read is on its way, or the page is gone.
    if (read !== reads || !main.isConnected) return false;
    if (error) {
      if (!children) {
        list.replaceChildren(card({ title: t("Children"), flush: true, body: errorState(error.message) }));
        return false;
      }
      failure = error.message;
    } else {
      children = found;
    }
    draw();
    if (hasActiveUpdate(children)) timer = setTimeout(load, POLL_MS);
    return true;
  }

  async function send(keys, request) {
    for (const key of keys) sending.add(key);
    summary = "";
    failure = "";
    draw();
    try {
      await request();
    } catch (error) {
      failure = error.message;
    }
    sending.clear();
    await load();
  }

  const updateOne = (name) => send([name], () => api.updateChildApp(name));

  async function updateAll() {
    const count = readyCount(children);
    const confirmed = await confirmDialog({
      title: t`Update ${childCount(count)}?`,
      message: t("Each one waits for its active work to finish, then restarts on the new version."),
      confirmLabel: t("Update"),
      tone: "primary",
    });
    if (!confirmed || !main.isConnected) return;
    await send(["*"], async () => { summary = applySummary(await api.updateAllChildApps()); });
  }

  if (!await load() || !selected) return;
  const child = children.find((item) => item.name === selected);
  openPeek({
    title: selected,
    titleMono: true,
    badge: child ? childChip(child) : null,
    body: child ? childPeekBody(child, { api, back: BACK }) : errorState(t("Child not found.")),
    onClose: () => { location.hash = BACK; },
  });
}
