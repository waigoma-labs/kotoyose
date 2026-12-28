// Sidebar: the order and grouping are fixed by the owner's design. Counts come from /admin/config where data exists.

import { el } from "../core/dom.js";
import { t } from "../core/i18n.js";
import { renderAccountMenu } from "./account-menu.js";
import { brandMark } from "./brand-mark.js";
import { childSwitch } from "./child-switch.js";
import { consoleUpdateNotice } from "./console-update.js";
import { updateNotice } from "./update-notice.js";


// `count` names a key of the config payload whose length is shown. The live ones are set as they are learned: "attention"
// by the dashboard, "running" (chats at work) by the attention feed.
const LIVE_COUNTS = new Set(["attention", "running"]);
export const NAV_GROUPS = [
  { items: [
    { key: "dashboard", label: t("Dashboard"), count: "attention" },
    { key: "chat", label: t("Chat"), count: "running", countTitle: t("Running") },
  ] },
  { label: t("Models"), items: [
    { key: "providers", label: t("Providers") },
    { key: "models", label: t("Models") },
    { key: "combos", label: t("Combos"), count: "pools" },
  ] },
  { label: t("Agents"), items: [
    { key: "aliases", label: t("Aliases"), count: "aliases" },
    { key: "toolsets", label: t("Toolsets"), count: "toolsets" },
  ] },
  { label: t("Library"), items: [
    { key: "prompts", label: t("Prompts"), count: "prompts" },
    { key: "skills", label: t("Skills"), count: "skills" },
    { key: "mcps", label: t("MCPs"), count: "mcps" },
    { key: "sources", label: t("Sources") },
  ] },
  { label: t("Machines"), items: [
    { key: "children", label: t("Children") },
    { key: "places", label: t("Places"), count: "places" },
  ] },
  { label: t("Monitor"), items: [
    { key: "usage", label: t("Usage") },
    { key: "imports", label: t("Imports") },
    { key: "executions", label: t("Executions") },
  ] },
];

function countOf(item, config, counts) {
  // Empty until it was counted; the span exists so setNavCount can fill it in.
  if (LIVE_COUNTS.has(item.count)) return counts[item.count] ?? "";
  if (!item.count || !config) return null;
  const source = config[item.count];
  return source ? Object.keys(source).length : null;
}

/** The sidebar as a node. `counts.attention` is filled in by the dashboard once it has loaded. */
export function renderSidebar({
  current, config, counts, host = null, session = null, onSignOut = null,
  settingsGroups = [], section = "general", consoleHash = "#/dashboard", chatHash = "#/chat",
}) {
  const inSettings = current === "settings";
  const navigation = inSettings ? settingsGroups : NAV_GROUPS;
  const groups = navigation.map((group) => el("div", { class: "nav-section" },
    group.label ? el("span", { class: "nav-section-label" }, group.label) : null,
    el("ul", { class: group.label ? "nav-list is-grouped" : "nav-list" }, group.items.map((item) => {
      const value = countOf(item, config, counts);
      return el("li", {},
        el("a", {
          class: "nav-link",
          href: inSettings ? `#/settings/${item.key}` : item.key === "chat" ? chatHash : `#/${item.key}`,
          "aria-current": item.key === (inSettings ? section : current) ? "page" : null,
          "data-nav": item.key,
        }, item.label, value === null || value === undefined
          ? null
          : el("span", { class: "nav-count", "data-count": item.key, title: item.countTitle ?? null }, String(value))));
    })),
  ));
  const drawerId = "console-nav-drawer";
  const toggleBtn = el("button", {
    type: "button",
    class: "btn btn-sm nav-toggle",
    "aria-expanded": "false",
    "aria-controls": drawerId,
  }, t("Menu"));

  const account = renderAccountMenu({ host, session, onSignOut });
  const foot = el("div", { class: "sidebar-foot" }, account.node);

  const drawer = el("div", { class: "sidebar-drawer", id: drawerId },
    el("nav", { "aria-label": inSettings ? t("Settings") : t("Main") },
      inSettings && el("a", { class: "nav-link", href: consoleHash }, t("← Back to Console")),
      inSettings && el("div", { class: "sidebar-settings-title" }, t("Settings")),
      groups),
    foot,
  );

  const sidebar = el("aside", { class: "sidebar", "aria-label": t("Console") },
    el("div", { class: "sidebar-bar" },
      el("div", { class: "brand" }, childSwitch() ?? [brandMark(), "Kotoyose"]),
      toggleBtn),
    drawer,
    updateNotice(),
    consoleUpdateNotice(),
  );

  const setMenuOpen = (open) => {
    sidebar.classList.toggle("is-menu-open", open);
    toggleBtn.setAttribute("aria-expanded", open ? "true" : "false");
  };

  toggleBtn.addEventListener("click", () => {
    setMenuOpen(!sidebar.classList.contains("is-menu-open"));
  });

  drawer.addEventListener("click", (event) => {
    const target = event.target;
    if (target && typeof target.closest === "function" && target.closest("a.nav-link")) {
      account.close();
      setMenuOpen(false);
    }
  });

  sidebar.setHost = account.setHost;
  sidebar.closeAccountMenu = account.close;
  return sidebar;
}

/** Update the sidebar's configuration counts in place, when the shell is kept across a navigation. */
export function refreshNavCounts(config) {
  for (const item of NAV_GROUPS.flatMap((group) => group.items)) {
    if (LIVE_COUNTS.has(item.count)) continue;
    const value = countOf(item, config, {});
    if (value !== null) setNavCount(item.key, value);
  }
}

/** Update a count shown in the sidebar, for counts that a page computes after loading. */
export function setNavCount(key, value) {
  const node = document.querySelector(`[data-count="${key}"]`);
  if (node) node.textContent = String(value);
}
