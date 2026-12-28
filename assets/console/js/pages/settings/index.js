// Settings: its pages in menu order and groups, where the links of earlier versions go now, and the page itself.

import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { lazyPage } from "../../core/lazy-page.js";
import { narrowPage } from "../../components/page.js";

export const SETTINGS_GROUPS = [
  { label: t("Basics"), items: [
    { key: "general", label: t("General"), about: t("Your data, and what happens after a restart"), render: lazyPage(() => import("./general.js"), "renderGeneral") },
    { key: "helpers", label: t("AI helpers"), about: t("Small jobs an AI model does for you"), render: lazyPage(() => import("./helpers.js"), "renderHelpers") },
    { key: "limits", label: t("Limits"), about: t("Reply time, going on alone and skill size"), render: lazyPage(() => import("./limits.js"), "renderLimits") },
  ] },
  { label: t("Access"), items: [
    { key: "secrets", label: t("Secrets"), about: t("API keys, tokens and passwords"), render: lazyPage(() => import("../secrets/index.js"), "renderSecrets") },
    { key: "apps", label: t("Connect other apps"), about: t("Use your models from other apps"), render: lazyPage(() => import("../endpoint/index.js"), "renderEndpoint") },
  ] },
  { label: t("System"), items: [
    { key: "updates", label: t("Updates"), about: t("New versions and restarting"), render: lazyPage(() => import("../updates/index.js"), "renderUpdates") },
    { key: "advanced", label: t("Advanced"), about: t("Database and this computer"), render: lazyPage(() => import("./advanced.js"), "renderAdvanced") },
  ] },
];
const SECTIONS = SETTINGS_GROUPS.flatMap((group) => group.items);
/** The menu of a phone, at `#/settings`; a wider window has it in the sidebar. */
const MENU = { key: "menu", label: t("Settings"), render: lazyPage(() => import("./menu.js"), "renderSettingsMenu") };

/** Page keys before 2.7.3. */
const MOVED = { automation: "helpers", endpoint: "apps", system: "advanced" };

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
  if (section !== MENU) main.append(el("a", { class: "settings-back", href: "#/settings" }, t("← Settings")));
  main.append(page);
  return section.render(page, { ...context, title: section.label, groups: SETTINGS_GROUPS, rest: rest.slice(1) });
}
