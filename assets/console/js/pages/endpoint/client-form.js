// Connect other apps: create / edit form for one app (a client in the settings file).

import { api, hostHasSandbox } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { checkRow, checkbox, field, selectInput, textInput } from "../../components/form.js";
import { confirmButton } from "../../components/confirm.js";
import { errorLine } from "../../components/states.js";
import { modelsField, placesField, workspaceDirsField } from "./client-fields.js";
import { CLIENT_NAME_RE, SURFACE_OPTIONS, clientHash } from "./model.js";

const emptyClient = () => ({ name: "", aliases: [], places: [hostHasSandbox() ? "isolated" : "local"], max_surface: null, workspace_roots: [], active_keys: [] });

/** Delete button for an existing client; disabled (with the reason) while active API keys are bound to it. */
function deleteClientControl(client, { status, tracker, setBusy }) {
  const activeKeys = client.active_keys || [];
  if (activeKeys.length > 0) {
    const button = el("button", {
      class: "btn btn-quiet-danger", type: "button", disabled: true,
      title: t`Still has a key: ${activeKeys.join(", ")}`,
    }, t("Remove app"));
    const hint = el("span", { class: "hint" },
      t`To remove this app, stop its key${activeKeys.length === 1 ? "" : "s"} first (${activeKeys.join(", ")}).`);
    return { button, hint };
  }
  const button = confirmButton({
    label: t("Remove app"),
    confirmLabel: t("Confirm remove"),
    status,
    setBusy,
    onConfirm: async () => {
      await api.deleteClient(client.name);
      tracker.markClean();
      location.hash = "#/settings/apps";
    },
  });
  return { button, hint: null };
}

function buildPayload(existing, controls) {
  const payload = {
    aliases: controls.models.read(),
    places: controls.places.read(),
    max_surface: controls.surface.value || null,
    allow_full: controls.allowFull.checked,
    workspace_roots: controls.workspaces.read(),
  };
  if (existing?.scopes !== undefined) payload.scopes = existing.scopes;
  return payload;
}

/**
 * @param {object} config console config (aliases, pools)
 * @param {object|null} existing the client being edited, or null to create one
 * @param {Set<string>|null} enrolled `child:<name>` places of enrolled children, null when unknown
 * @param {() => Promise<void>} refresh
 * @param {{attach: Function, markDirty: Function, markClean: Function}} tracker
 */
export function clientForm(config, existing, enrolled, refresh, tracker) {
  const isNew = existing === null;
  const start = existing || emptyClient();
  const status = errorLine("");

  const name = textInput(start.name, {
    required: true, pattern: CLIENT_NAME_RE.source, placeholder: "notes-app", "aria-label": t("Name"),
  }, { mono: false });
  const controls = {
    models: modelsField(config, start.aliases, () => tracker.markDirty()),
    places: placesField(start, enrolled),
    surface: selectInput(start.max_surface || "read", SURFACE_OPTIONS.map(([value, label]) => ({ value, label })),
      { "aria-label": t("What it can do") }),
    allowFull: checkbox(start.allow_full, { "aria-label": t("Allow everything") }),
    workspaces: workspaceDirsField(start.workspace_roots),
  };

  const noLimits = el("div", { class: "field wide" },
    el("span", { class: "field-label" }, t("No limits")),
    checkRow(controls.allowFull, t("Allow everything"), el("span", { class: "muted small" }, t("Required for “Everything”"))));
  // Only the widest choice needs it; one that is on stays in sight.
  const syncLimits = () => { noLimits.hidden = controls.surface.value !== "full" && !controls.allowFull.checked; };
  controls.surface.addEventListener("change", syncLimits);
  syncLimits();

  const save = el("button", { class: "btn btn-primary", type: "submit" }, isNew ? t("Add app") : t("Save"));
  const remove = isNew ? null : deleteClientControl(start, { status, tracker, setBusy: (busy) => { save.disabled = busy; } });

  const submit = async (event) => {
    event.preventDefault();
    status.textContent = "";
    const clientName = isNew ? name.value.trim() : start.name;
    if (!CLIENT_NAME_RE.test(clientName)) {
      status.textContent = t("Use lowercase letters, digits and hyphens for the name, starting with a letter or digit.");
      return;
    }
    save.disabled = true;
    try {
      await api.putClient(clientName, buildPayload(existing, controls));
      tracker.markClean();
      const target = clientHash(clientName);
      if (location.hash === target) await refresh();
      else location.hash = target;
    } catch (failure) {
      status.textContent = failure.message;
    } finally {
      save.disabled = false;
    }
  };

  const form = el("form", { class: "form", onsubmit: submit },
    el("div", { class: "form-grid" },
      // An app keeps its name, which is the title of the panel.
      isNew ? field(t("Name"), name, { wide: true, hint: el("span", { class: "hint" }, t("Lowercase letters, digits and hyphens.")) }) : null,
      controls.models.node,
      controls.places.node,
      field(t("What it can do"), controls.surface),
      noLimits,
      controls.workspaces.node),
    status,
    remove?.hint,
    el("div", { class: "form-actions" },
      el("div", { class: "form-actions-end" }, remove?.button, save)));
  tracker.attach(form);
  return form;
}
