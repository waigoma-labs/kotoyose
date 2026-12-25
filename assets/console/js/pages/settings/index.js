import { lazyPage } from "../../core/lazy-page.js";

export const SETTINGS_SECTIONS = [
  { key: "general", label: "General", render: lazyPage(() => import("./general.js"), "renderGeneral") },
  { key: "automation", label: "Automation", render: lazyPage(() => import("./automation.js"), "renderAutomation") },
  { key: "updates", label: "Updates", render: lazyPage(() => import("../updates/index.js"), "renderUpdates") },
  { key: "endpoint", label: "Endpoint", render: lazyPage(() => import("../endpoint/index.js"), "renderEndpoint") },
  { key: "secrets", label: "Secrets", render: lazyPage(() => import("../secrets/index.js"), "renderSecrets") },
  { key: "limits", label: "Limits", render: lazyPage(() => import("../limits/index.js"), "renderLimits") },
  { key: "system", label: "System", render: lazyPage(() => import("../machine/index.js"), "renderMachine") },
];

export function settingsSection(key) {
  return SETTINGS_SECTIONS.find((section) => section.key === key) ?? SETTINGS_SECTIONS[0];
}

export function renderSettings(main, { rest, ...context }) {
  const section = settingsSection(rest[0]);
  return section.render(main, { ...context, title: section.label, rest: rest.slice(1) });
}
