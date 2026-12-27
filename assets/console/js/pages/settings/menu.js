// Settings on a phone: the pages as a list, with what each one is for and what waits there.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { pageHeader } from "../../components/page.js";
import { settingList, stateText } from "../../components/setting-row.js";
import { MODEL_HELPERS } from "./helpers.js";

/** Helpers that are on but do nothing until a model is chosen. */
async function helpersState() {
  const settings = await Promise.all(MODEL_HELPERS.map((helper) => helper.load()));
  const waiting = settings.filter((item) => item.enabled && !(item.candidates ?? []).length).length;
  return waiting ? stateText(t`${waiting} ${waiting === 1 ? "needs" : "need"} a model`, "warning") : null;
}

async function updateState() {
  const { phase, restart_only: restartOnly, latest } = await api.hostUpdate({ redirectOnUnauthorized: false });
  if (restartOnly || !latest?.version || !["available", "ready"].includes(phase)) return null;
  return stateText(t`${latest.version.replace(/^v/, "")} is ${phase}`, "on");
}

const STATES = { helpers: helpersState, updates: updateState };

export function renderSettingsMenu(main, { title = t("Settings"), groups }) {
  main.append(pageHeader({ title }), el("nav", { class: "settings-menu", "aria-label": t("Settings pages") }, groups.map((group) => settingList(group.items.map(({ key, label, about }) => {
    const state = el("span", { class: "settings-menu-state" });
    // The menu works without these: a failure just leaves the line out.
    STATES[key]?.().then((node) => { if (node) state.replaceChildren(node); }, () => {});
    return el("a", { class: "settings-menu-link", href: `#/settings/${key}` },
      el("strong", {}, label), el("span", {}, about), state);
  }), { title: group.label }))));
}
