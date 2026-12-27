// Settings: its pages in menu order and groups, where the links of earlier versions go now, and the page itself.

import { el } from "../../core/dom.js";
import { lazyPage } from "../../core/lazy-page.js";
import { narrowPage } from "../../components/page.js";

export const SETTINGS_GROUPS = [
  { label: "Basics", items: [
    { key: "general", label: "General", about: "Your data, and what happens after a restart", render: lazyPage(() => import("./general.js"), "renderGeneral") },
    { key: "helpers", label: "AI helpers", about: "Small jobs an AI model does for you", render: lazyPage(() => import("./helpers.js"), "renderHelpers") },
  ] },
  { label: "Access", items: [
    { key: "secrets", label: "Secrets", about: "API keys, tokens and passwords", render: lazyPage(() => import("../secrets/index.js"), "renderSecrets") },
    { key: "apps", label: "Connect other apps", about: "Use your models from other apps", render: lazyPage(() => import("../endpoint/index.js"), "renderEndpoint") },
  ] },
  { label: "System", items: [
    { key: "updates", label: "Updates", about: "New versions and restarting", render: lazyPage(() => import("../updates/index.js"), "renderUpdates") },
    { key: "advanced", label: "Advanced", about: "Limits, database and this computer", render: lazyPage(() => import("./advanced.js"), "renderAdvanced") },
  ] },
];
const SECTIONS = SETTINGS_GROUPS.flatMap((group) => group.items);
/** The menu of a phone, at `#/settings`; a wider window has it in the sidebar. */
const MENU = { key: "menu", label: "Settings", render: lazyPage(() => import("./menu.js"), "renderSettingsMenu") };

/** Page keys before 2.7.3. */
const MOVED = { automation: "helpers", endpoint: "apps", limits: "advanced", system: "advanced" };

const isNarrow = () => Boolean(globalThis.matchMedia?.("(max-width: 900px)")?.matches);

export function settingsSection(key) {
  if (!key && isNarrow()) return MENU;
  return SECTIONS.find((section) => section.key === (MOVED[key] ?? key)) ?? SECTIONS[0];
}

/** The address a Settings link belongs at now, or undefined when it is there already. */
export function settingsHash(hash, rest) {
  const { key } = settingsSection(rest[0]);
  if (rest[0] === key || (!rest[0] && key === MENU.key)) return undefined;
  return MOVED[rest[0]] ? hash.replace(/^#\/?settings\/[^/?]+/, `#/settings/${key}`) : "#/settings/general";
}

export function renderSettings(main, { rest, ...context }) {
  const section = settingsSection(rest[0]);
  const page = narrowPage("settings-page");
  if (section !== MENU) main.append(el("a", { class: "settings-back", href: "#/settings" }, "← Settings"));
  main.append(page);
  return section.render(page, { ...context, title: section.label, groups: SETTINGS_GROUPS, rest: rest.slice(1) });
}
