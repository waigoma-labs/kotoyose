// Dashboard: what needs attention, and the latest requests. Uses only the existing admin reads.

import { cliVersionLabel, providerOf, providerPanels } from "../../components/provider-badges.js";
import { findModel, modelLabel } from "../../components/model-label.js";
import { cooldownSource, parseCooldownKey } from "../../components/cooldown-key.js";
import { api, encodeSegment } from "../../core/api.js";
import { anyChecking, connectionPoller } from "../../core/connection-poll.js";
import { setNavCount } from "../../components/nav.js";
import { autoChip, delegatedChip, dot, isDelegatedTurn, isWakeTurn, statusLabel, statusTone } from "../../components/badge.js";
import { el, preservingFocus } from "../../core/dom.js";
import { card } from "../../components/card.js";
import { pageHeader } from "../../components/page.js";
import { emptyState, errorLine, errorState, loadingState } from "../../components/states.js";
import { dataTable, rowMeta } from "../../components/list.js";
import { count, timeLabel } from "../../core/format.js";
import { counted, locale, t } from "../../core/i18n.js";
import { CONNECTION_AUTH_LABELS, connectionAuthBadge, connectionAttention, connectionHash, connectionProviderId } from "../../components/provider-connections.js";
import { guideHash, isFresh, nextStepsWanted, setNextSteps } from "../start/model.js";
import { quotaSignature, renderCompactQuota, renderQuotaRows } from "../../components/provider-quota.js";

const ACTIVITY_LIMIT = 10;
/** Shown until something can answer a chat; the guide itself opens only on the first visit. */
const SETUP_ITEM = {
  tone: "warning", title: t("Nothing is set up yet"), detail: [t("Choose an AI tool and a folder to start your first chat.")],
  action: { label: t("Get started"), href: "#/start" },
};

const UPDATE_OFFERS = new Map([
  ["available", { title: t("Update available"), detail: t("Download and install it from Updates.") }],
  ["ready", { title: t("Update ready"), detail: t("Downloaded and verified. Install it from Updates.") }],
]);

/** Items that need a person, built from the config, pool state, and connection health. */
export function attentionItems(config, pools, connections = [], catalog = null) {
  const items = [];
  for (const conn of connections || []) {
    const state = (conn && conn.state) || {};
    const attention = connectionAttention(conn);
    if (attention.needsAttention) {
      const statusText = attention.reasons.join(", ");
      const detailParts = [conn.provider, CONNECTION_AUTH_LABELS[conn.kind] ?? conn.kind];
      if (state.plan) detailParts.push(state.plan);
      if (state.last_error) detailParts.push(state.last_error);
      items.push({
        tone: attention.severity || "warning",
        title: t`Connection ${conn.id}: ${statusText}`,
        detail: detailParts,
        action: { label: t("Open connection"), href: connectionHash(conn.id, connectionProviderId(conn, config)) },
      });
    }
  }
  const connectionIds = [...Object.keys(config?.connections || {}), ...(connections || []).map((conn) => conn.id)];
  for (const [name, runtime] of Object.entries(pools.pools || {})) {
    if (runtime.cooldown_until && Date.parse(runtime.cooldown_until) > Date.now()) {
      const parsed = parseCooldownKey(name, connectionIds);
      const label = parsed.model === null ? t("All models") : modelLabel(findModel(catalog, parsed.model) || { model_ref: parsed.model });
      const conn = (connections || []).find((item) => item.id === parsed.connection);
      const action = parsed.model !== null ? { label: t("Open model"), href: `#/models/${encodeSegment(parsed.model)}` }
        : conn ? { label: t("Open connection"), href: connectionHash(conn.id, connectionProviderId(conn, config)) } : undefined;
      items.push({
        tone: "warning", title: t`${[cooldownSource(parsed), label].filter(Boolean).join(" · ")} cooling down`,
        detail: [runtime.last_error, t`Until ${timeLabel(runtime.cooldown_until)}`],
        action,
      });
    }
  }
  return items;
}

export function hostUpdateItem(view) {
  if (!view?.supported) return null;
  const action = { label: t("Open Updates"), href: "#/settings/updates" };
  if (view.phase === "installed") {
    return {
      tone: "warning",
      title: t("Restart to finish the update"),
      detail: [t("The new version is installed. Restart the host to use it.")],
      action,
    };
  }
  const offer = UPDATE_OFFERS.get(view.phase);
  const version = view.latest?.version;
  if (!offer || !version) return null;
  return {
    tone: "positive",
    title: `${offer.title} — v${version.replace(/^v/, "")}`,
    detail: [offer.detail],
    action,
  };
}

function attentionRow(item) {
  return el("div", { class: "attention-item" },
    item.ring ? dot("ring-warning") : dot(item.tone),
    el("div", { class: "attention-text" },
      el("span", { class: "item-name" }, item.title),
      rowMeta(item.detail)),
    item.action ? el("a", { href: item.action.href, class: "small" }, item.action.label) : null,
  );
}

function attentionCard() {
  const body = el("div", { class: "attention" }, loadingState());
  const tally = el("span", { class: "mono muted small" });
  tally.hidden = true;
  const node = card({ title: t("Needs attention"), actions: tally, flush: true, body, ariaLabel: t("Needs attention") });
  return { card: node, body, tally };
}

function activityCard() {
  const body = el("div", {}, loadingState());
  const node = card({
    title: t("Recent activity"),
    actions: el("span", { class: "small muted" }, t("Latest requests")),
    flush: true,
    body,
    ariaLabel: t("Recent activity"),
  });
  return { card: node, body };
}

function quotaCard() {
  const body = el("div", {}, loadingState());
  const section = el("section", { class: "families-list", "aria-label": t("Subscription quota") },
    el("h2", { class: "card-title" }, t("Quota")),
    body);
  return { card: section, body };
}

const NEXT_STEPS = [
  { title: t("Name chats automatically"), detail: [t("A small model gives each new chat a title. Other small jobs are there too.")], action: { label: t("Open AI helpers"), href: "#/settings/helpers" } },
  { title: t("Bring your skills and plugins"), detail: [t("Import them from Git or from a folder on this machine.")], action: { label: t("Open Sources"), href: "#/sources" } },
  { title: t("Use another computer too"), detail: [t("Install Kotoyose Child there, and chats can work on that machine.")], action: { label: t("Open Children"), href: "#/children" } },
  { title: t("Back up your conversations"), detail: [t("See where they are kept, and download a copy.")], action: { label: t("Open General"), href: "#/settings/general" } },
];

/** Shown after the first-run guide, until dismissed; `null` for everyone else. */
function nextStepsCard(config) {
  if (isFresh(config) || !nextStepsWanted()) return null;
  const hasFolder = Object.values(config.places ?? {}).some((place) => place?.cwd);
  const items = hasFolder ? NEXT_STEPS : [
    { title: t("Choose a folder to work in"), detail: [t("Chats start there. It is one step of Get started.")], action: { label: t("Get started"), href: "#/start" } }, ...NEXT_STEPS];
  const node = card({
    title: t("What's next"), flush: true, ariaLabel: t("What's next"),
    actions: el("button", { class: "btn btn-sm", type: "button", onclick: () => { setNextSteps("dismissed"); node.remove(); } }, t("Dismiss")),
    body: el("div", { class: "attention" }, items.map((item) => attentionRow({ ...item, tone: "" }))),
  });
  return node;
}

/** Providers の「Show quota on Dashboard」を外した connection は Dashboard の残量にも出さない。 */
export function quotaConnections(connections) {
  const subs = (connections || []).filter((conn) => conn && conn.kind === "subscription");
  const shown = subs.filter((conn) => conn.show_quota !== false);
  return { shown, hidden: subs.length - shown.length };
}

function renderQuotaList(connections, config, setSecretNames, openQuota) {
  const { shown: subs, hidden } = quotaConnections(connections);
  const hiddenNote = hidden > 0
    ? el("p", { class: "small muted quota-hidden-note" },
      t`${hidden} hidden by “Show quota on Dashboard” in Providers.`)
    : null;
  if (subs.length === 0) {
    return card({
      flush: true,
      body: [
        emptyState(hidden > 0
          ? t("Quota is hidden for every subscription connection.")
          : t("No subscription connections configured.")),
        hiddenNote,
      ],
    });
  }
  // 参照 (quota_from) と完全一致の残量は 1 行にまとめる。
  const owners = new Map();
  const rows = new Map(subs.map((conn) => {
    const state = conn.state || {};
    const quota = Array.isArray(state.quota) ? state.quota : [];
    const quotaVia = conn.quota_from || state.quota_via || null;
    let duplicateOf = null;
    if (!quotaVia && quota.length > 0) {
      const sig = quotaSignature(quota);
      if (sig && owners.has(sig)) duplicateOf = owners.get(sig);
      else if (sig) owners.set(sig, conn.id);
    }
    const compactSource = quotaVia || duplicateOf;
    const bars = compactSource
      ? renderCompactQuota(quota, {
        kind: quotaVia ? "via" : "same", sourceId: compactSource, via: quotaVia,
        open: openQuota.has(conn.id),
        onToggle: (open) => { if (open) openQuota.add(conn.id); else openQuota.delete(conn.id); },
      })
      : renderQuotaRows(quota, { via: null });
    const badge = connectionAuthBadge(conn, setSecretNames);
    const noQuota = state.checking === true && quota.length === 0 ? t("Checking quota…")
      : state.child_quota_shared === false ? t("Quota not shared") : t("No quota telemetry yet");
    return [conn, el("div", { class: "quota-row" },
      el("div", { class: "quota-conn-meta" },
        el("div", { class: "conn-row-top" },
          el("a", { class: "row-title", href: connectionHash(conn.id, connectionProviderId(conn, config)) }, conn.id),
          el("span", { class: "row-status" }, dot(badge.tone), badge.label)),
        rowMeta(state.plan, cliVersionLabel(state.cli_version), badge.detail)),
      bars || (!state.child_state || state.child_state === "online"
        ? el("span", { class: "small muted" }, noQuota) : null))];
  }));
  return el("div", { class: "families-list quota-list" }, hiddenNote,
    providerPanels(subs, (conn) => providerOf(conn, config), config, ["connection", "connections"], (conn) => rows.get(conn)));
}

function activityTable(items) {
  if (items.length === 0) return emptyState(t("No requests yet."));
  return dataTable(
    [{ label: t("Time") }, { label: t("Alias") }, { label: t("Status") },
      { label: t("Tokens in"), num: true }, { label: t("Tokens out"), num: true }],
    items.map((row) => [
      el("span", { class: "mono small" }, timeLabel(row.received_at)),
      el("span", { class: "row-title-line" },
        el("span", { class: "item-name" }, row.model || ""),
        isDelegatedTurn(row) ? delegatedChip() : null,
        isWakeTurn(row) ? autoChip() : null),
      el("span", { class: "row-status small" }, dot(statusTone(row.status)), statusLabel(row.status) || "—"),
      el("span", { class: "mono small" }, count(row.tokens_in)),
      el("span", { class: "mono small" }, count(row.tokens_out)),
    ]));
}

export async function renderDashboard(main, { config, counts }) {
  const guide = guideHash(config);
  if (guide) {
    location.replace(guide);
    return undefined;
  }
  const aliases = Object.keys(config.aliases || {}).length;
  const stamp = new Date().toLocaleString(locale, { hour12: false });
  const attention = attentionCard();
  const quota = quotaCard();
  const activity = activityCard();
  main.append(
    pageHeader({
      title: t("Dashboard"),
      subtitle: aliases ? counted(aliases, "alias", "aliases") : null,
      actions: el("span", { class: "mono small muted" }, stamp),
    }),
    attention.card,
    ...[nextStepsCard(config)].filter(Boolean),
    quota.card,
    activity.card,
  );

  const [pools, interactions, connectionsRes, secretsRes, childrenRes, catalogRes, hostUpdateRes] = await Promise.allSettled([
    api.poolState(),
    api.interactions(ACTIVITY_LIMIT, { includeSubagents: true }),
    api.connections({ cached: true }),
    api.secrets(),
    api.children(),
    api.componentsCatalog(),
    api.hostUpdate({ redirectOnUnauthorized: false }),
  ]);
  if (!main.isConnected) return;
  const updateItem = hostUpdateItem(hostUpdateRes.value);
  const secretsList = secretsRes.status === "fulfilled" ? ((secretsRes.value && secretsRes.value.secrets) || []) : [];
  const setSecretNames = new Set(secretsList.filter((s) => s.set !== false).map((s) => s.name));
  let connections = connectionsRes.status === "fulfilled" && Array.isArray(connectionsRes.value && connectionsRes.value.connections)
    ? connectionsRes.value.connections
    : [];
  const openQuota = new Set();

  function drawAttention() {
    const hasPools = pools.status === "fulfilled";
    const items = hasPools
      ? attentionItems(config, pools.value, connections, catalogRes.value)
      : attentionItems(config, { pools: {} }, connections);
    if (hasPools) {
      for (const child of childrenRes.status === "fulfilled" ? childrenRes.value.children || [] : []) {
        const state = child.state || child.child_state;
        if (state === "disconnected" || state === "revoked") items.push({ tone: "warning", title: t`Child ${child.name}: ${state === "revoked" ? t("revoked") : t("disconnected")}`, action: { label: t("Open children"), href: "#/children" } });
      }
    }
    if (updateItem) items.push(updateItem);
    if (isFresh(config)) items.unshift(SETUP_ITEM);
    if (hasPools || updateItem) {
      counts.attention = items.length;
      setNavCount("dashboard", items.length);
      attention.tally.hidden = items.length === 0;
      attention.tally.textContent = counted(items.length, "item");
    }
    const rows = items.map(attentionRow);
    if (!hasPools) {
      rows.unshift(el("div", { class: "card-body stack" },
        errorLine(t`Attention data is unavailable: ${pools.reason.message}`),
        el("p", { class: "hint" }, t("Connection attention is shown below."))));
    } else if (rows.length === 0) {
      rows.push(attentionRow(anyChecking(connections)
        ? { tone: "ring-positive", title: t("Checking connections…") }
        : { tone: "positive", title: t("Nothing needs attention") }));
    }
    preservingFocus(attention.body, () => attention.body.replaceChildren(...rows));
  }

  function drawQuota() {
    preservingFocus(quota.body, () =>
      quota.body.replaceChildren(renderQuotaList(connections, config, setSecretNames, openQuota)));
  }

  drawAttention();
  if (connectionsRes.status === "fulfilled") {
    drawQuota();
  } else {
    quota.body.replaceChildren(errorState(t`Quota data is unavailable: ${connectionsRes.reason.message}`));
  }

  if (interactions.status === "fulfilled") {
    activity.body.replaceChildren(activityTable(interactions.value.items || []));
  } else {
    activity.body.replaceChildren(errorState(t`Recent activity is unavailable: ${interactions.reason.message}`));
  }

  let shown = JSON.stringify(connections);
  const poller = connectionPoller(main, {
    apply(response) {
      const next = response?.connections || [];
      const signature = JSON.stringify(next);
      if (signature === shown) return;
      shown = signature;
      connections = next;
      drawAttention();
      drawQuota();
    },
    onError(error) {
      quota.body.append(errorState(t`Could not update connection status: ${error.message}`));
    },
  });
  poller.watch(connections);
  return poller.teardown;
}
