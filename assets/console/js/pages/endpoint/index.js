// Settings > Connect other apps: the address of this Host's OpenAI-compatible API, and the apps that may use it.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { pageHeader } from "../../components/page.js";
import { settingList } from "../../components/setting-row.js";
import { errorState, loadingState } from "../../components/states.js";
import { openClientPeek } from "./client-peek.js";
import { addressRow, appsList, strayKeys } from "./view.js";

/** `child:<name>` places of enrolled children, or null when the children could not be loaded. */
async function loadEnrolledPlaces() {
  try {
    const { children } = await api.children();
    return new Set(children.filter((child) => !child.revoked).map((child) => `child:${child.name}`));
  } catch {
    return null;
  }
}

export async function renderEndpoint(main, { title = "Connect other apps", config = {}, rest = [], refresh }) {
  const apps = el("div", { class: "page-stack" }, settingList(loadingState()));
  main.append(
    pageHeader({
      title,
      subtitle: "Use your Kotoyose models from other apps that support the OpenAI API. You do not need this to chat here.",
    }),
    settingList([addressRow()]),
    apps);

  let loaded;
  try {
    loaded = await Promise.all([api.apiKeys(), api.clients(), loadEnrolledPlaces()]);
  } catch (error) {
    if (!main.isConnected) return;
    const retry = el("button", { class: "btn btn-sm", type: "button", onclick: () => refresh() }, "Retry");
    apps.replaceChildren(settingList(errorState(`Could not load your apps: ${error.message}`, retry)));
    return;
  }
  if (!main.isConnected) return;

  const [{ keys = [] }, { clients = [] }, enrolled] = loaded;
  const selectedName = rest[0] === "clients" ? (rest[1] || null) : null;
  apps.replaceChildren(...[
    appsList(clients, { keys, enrolled, refresh }),
    strayKeys(keys, clients, refresh),
  ].filter(Boolean));
  openClientPeek({ config, selectedName, clients, enrolled, refresh });
}
