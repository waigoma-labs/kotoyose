// Connect other apps: the side peek that adds or edits an app.

import { el } from "../../core/dom.js";
import { placeGateMessage } from "../../core/format.js";
import { t } from "../../core/i18n.js";
import { createDirtyTracker, openPeek } from "../../components/peek.js";
import { errorState } from "../../components/states.js";
import { clientForm } from "./client-form.js";
import { NEW_CLIENT, clientSummary } from "./model.js";

function blockedModelsSection(client) {
  const blocked = Object.entries(client.place_blocked_models || {});
  if (blocked.length === 0) return null;
  return el("div", { class: "field-stack" },
    el("span", { class: "field-label" }, t("Models hidden because of where the app can run")),
    el("ul", {}, blocked.map(([alias, places]) =>
      el("li", {}, el("strong", {}, alias), " — ", placeGateMessage(places)))));
}

/** Open the peek for `selectedName` (an app, or NEW_CLIENT); does nothing without a selection. */
export function openClientPeek({ config, selectedName, clients, enrolled, refresh }) {
  if (!selectedName) return;
  const onClose = () => { location.hash = "#/settings/apps"; };
  const isNew = selectedName === NEW_CLIENT;
  const existing = isNew ? null : clients.find((client) => client.name === selectedName);
  if (!isNew && !existing) {
    openPeek({
      title: selectedName,
      subtitle: t("Not found"),
      body: el("div", { class: "stack" },
        errorState(t`App "${selectedName}" was not found.`),
        el("a", { href: "#/settings/apps" }, t("Back to Connect other apps"))),
      onClose,
    });
    return;
  }

  const tracker = createDirtyTracker();
  openPeek({
    title: isNew ? t("Add an app") : existing.name,
    subtitle: isNew ? t("You create its key next.") : clientSummary(existing),
    body: [clientForm(config, existing, enrolled, refresh, tracker), existing && blockedModelsSection(existing)].filter(Boolean),
    onClose,
    isDirty: tracker.isDirty,
  });
}
