// Models: the provider catalog and the overrides applied to its entries.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { effortStepsFor } from "../../core/model-catalog.js";
import { descriptionField, itemList, propertyRows } from "../../components/settings-parts.js";
import { entityForm, entityHash, entityPage, SAVED } from "../../components/entity-page.js";
import { selectInput, textInput } from "../../components/form.js";
import { modelLabel, providerLabel } from "../../components/model-label.js";
import { confirmDiscardChanges, isPeekDirty } from "../../components/peek.js";
import { notice } from "../../components/states.js";
import { usedBySection } from "../../components/used-by.js";
import { catalogNotice, loadCatalog, placeMatrixSection } from "../library-components/sections.js";
import { composeUsers, modelBody } from "../library-components/component-model.js";
import { bridgeNote } from "../providers/bridge-model.js";
import { modelEffortFields } from "./model-efforts.js";
import { automaticCostLabel } from "./model-cost.js";
import { strengthsBody } from "./model-strengths.js";
import { strengthsField } from "./model-strengths-field.js";
import { COST_TIERS, costTier, modelRow } from "./model-row.js";
import { isUnsupported, pageModels, sourceLines, unsupportedTitle } from "./model-support.js";
import { dot } from "../../components/badge.js";

export const modelHash = (name) => entityHash("models", name);

function readNumber(input) {
  const raw = input.value.trim();
  return raw === "" ? null : Number(raw);
}

/** "1 · cheapest" … "5 · most expensive" for the tiers the server accepts. */
function costChoices(costs) {
  return costs.map((cost) => {
    const tier = costTier(cost);
    const note = tier === 1 ? t(" · cheapest") : tier === COST_TIERS ? t(" · most expensive") : "";
    return { value: String(cost), label: `${cost}${note}` };
  });
}

/** Both prices, or null when both are empty; one without the other is an error. */
function readPrice(input, output) {
  const price = { input: readNumber(input), output: readNumber(output) };
  if (price.input === null && price.output === null) return null;
  if (price.input === null || price.output === null) throw new Error(t("Set both the input and the output price, or neither."));
  return price;
}

export async function renderModels(main, context) {
  const { refresh } = context;
  const [{ catalog, error }, overrides] = await Promise.all([
    loadCatalog(), api.models().then(({ models }) => ({ models }), (error) => ({ error })),
  ]);
  if (!main.isConnected) return;
  const listed = pageModels(catalog);
  const providers = [...new Set(listed.map(({ provider }) => provider).filter(Boolean))].sort();
  const configured = Object.entries(overrides.models || {}).map(([ref, override]) => {
    const separator = ref.indexOf("/");
    return { model_ref: ref, provider: ref.slice(0, separator), model: ref.slice(separator + 1),
      label: override.label, sources: ["config"] };
  });
  const items = Object.fromEntries((catalog ? listed : configured).map((model) => [model.model_ref, model]));
  // Where each CLI provider's list comes from, when it was fetched, and why the last fetch failed.
  const sources = sourceLines(catalog?.model_sources);
  const sourceList = sources.length ? el("div", { class: "model-sources", "aria-label": t("Model list sources") },
    sources.map(({ provider, text, tone }) => el("p", { class: "hint" }, dot(tone), ` ${providerLabel(provider)}: ${text}`))) : null;
  const status = el("span", { class: "hint", role: "status" }, context.notice === SAVED ? null : context.notice);
  const refreshButton = el("button", { class: "btn", type: "button", onclick: async () => {
    if (isPeekDirty() && !await confirmDiscardChanges()) return;
    refreshButton.disabled = true;
    status.textContent = "";
    try {
      const { providers = {}, errors = {} } = await api.refreshModels();
      const message = [t("List refreshed"),
        ...Object.entries(providers).map(([provider, count]) => `${providerLabel(provider)}: ${count}`),
        ...Object.entries(errors).map(([connection, reason]) => `${connection}: ${reason}`),
      ].join(" · ");
      if (main.isConnected) {
        status.textContent = message;
        await refresh({ notice: message });
      }
    } catch (error) {
      status.textContent = error.message;
    } finally {
      refreshButton.disabled = false;
    }
  } }, t("Refresh list"));
  return entityPage(main, context, {
    route: "models",
    title: t("Models"),
    subtitle: t("What each provider offers and where it runs."),
    newLabel: t("Add model"),
    singular: t("model"),
    items,
    emptyText: t("No models available."),
    notices: [catalogNotice(error),
      overrides.error ? notice(t`Could not load model overrides: ${overrides.error.message}`) : null, sourceList, status],
    headerActions: [refreshButton],
    groupBy: (model) => providerLabel(model.provider),
    searchText: (ref, model) => `${modelLabel(model)} ${ref}`,
    // The server orders the catalog: provider, then each family's newest model, by price.
    ordered: true,
    row: (_ref, model) => modelRow(model),
    editor: ({ name, isNew, value: entry }) => {
      if (overrides.error) throw overrides.error;
      const value = overrides.models?.[name] || {};
      const steps = entry?.effort_options ?? effortStepsFor(catalog, name);
      const provider = selectInput(undefined, providers, { required: true, "aria-label": t("Provider") });
      const label = textInput(value.label ?? "", { "aria-label": t("Label") }, { mono: false });
      const costs = catalog?.costs;
      const savedCost = costTier(value.cost);
      // The price in effect (bundled or saved) shows through empty fields.
      const shownPrice = value.price ?? entry?.price ?? null;
      const priceInput = (key, label) => textInput(value.price?.[key] ?? "", {
        "aria-label": label, type: "number", min: 0, step: "any", placeholder: shownPrice?.[key] ?? "",
      });
      const inputPrice = priceInput("input", t("Input price"));
      const outputPrice = priceInput("output", t("Output price"));
      const catalogOutputPrice = value.price ? null : entry?.price?.output;
      const bundledCost = value.cost == null && value.price == null ? costTier(entry?.cost) : null;
      const autoLabel = () => automaticCostLabel(readNumber(outputPrice) ?? catalogOutputPrice, bundledCost);
      const cost = selectInput(costs && savedCost ? String(savedCost) : "",
        [{ value: "", label: autoLabel() }, ...costChoices(costs ?? [])], { "aria-label": t("Cost"), disabled: !costs });
      const autoOption = cost.children[0];
      outputPrice.addEventListener("input", () => { autoOption.textContent = autoLabel(); });
      const description = descriptionField(value.description);
      const effortFields = modelEffortFields(steps, value, isNew);
      const contextWindow = textInput(value.context_window ?? "", { "aria-label": t("Context window"), type: "number", min: 0 });
      const connectionOptions = entry?.connection_options ?? (entry?.connections ?? []).map(({ name }) => name);
      const viaNote = (name) => bridgeNote({ ...context.config?.connections?.[name], id: name });
      const connections = itemList({
        unit: t("connection"), describe: (name) => viaNote(name) || undefined, items: value.connections ?? [], ordered: true, menuMode: "add",
        options: connectionOptions.map((name) => ({
          value: name, label: name, description: viaNote(name) || undefined,
        })),
      });
      const originalStrengths = value.strengths ?? entry?.strengths ?? null;
      const strengths = strengthsField(originalStrengths);
      // Track the raw price fields so an incomplete pair can be edited before save validation runs.
      const snapshot = () => JSON.stringify([
        label.value, description.value, cost.value, inputPrice.value, outputPrice.value,
        effortFields.read(), contextWindow.value, connections.read(), strengths.read(),
      ]);
      let savedFields = snapshot();
      const { form, isDirty } = entityForm({
        name: isNew ? null : name,
        title: isNew ? undefined : modelLabel(entry),
        nameLabel: isNew ? t("Model ID") : t("Model reference"),
        validate: (raw) => raw.trim() ? { name: raw.trim() } : { error: t("Model ID is required.") },
        className: "model-editor",
        isChanged: isNew ? null : () => snapshot() !== savedFields,
        header: { description, badge: isNew ? null : el("span", { class: "model-ref mono hint" }, name) },
        sections: [
          isUnsupported(entry) ? notice(unsupportedTitle(entry)) : null,
          propertyRows([
            ...(isNew ? [{ label: t("Provider"), control: provider }] : []),
            { label: t("Label"), control: label },
            ...effortFields.rows,
            { label: t("Context window"), control: contextWindow, hint: t("Tokens. Empty leaves it to the provider.") },
            { label: t("Cost"), control: cost, hint: t("Auto follows the output price.") },
            { label: t("Input price"), control: inputPrice, hint: t("USD per 1M tokens.") },
            { label: t("Output price"), control: outputPrice, hint: t("Empty uses the bundled price.") },
            { label: t("Strengths"), control: strengths.node,
              hint: t("1 (weak) to 5 (strong). Editing a score records it as a manual measurement.") },
            { label: t("Preferred connections, in order"),
              control: el("div", { role: "group", "aria-label": t("Preferred connections, in order") },
                isNew ? el("p", { class: "hint" }, t("Save the model to choose connections.")) : connections.node),
              hint: t("Tried top to bottom on each place. Empty uses the connections of the provider.") },
          ]),
          isNew ? null : usedBySection(composeUsers(catalog, "model", name), { singular: t("model"), who: t("compose alias") }),
          isNew ? null : placeMatrixSection(entry),
        ],
        notice: context.notice === SAVED ? SAVED : null,
        back: "#/models",
        refresh,
        removeLabel: entry?.sources?.some((source) => source !== "config") ? t("Reset overrides") : t("Delete"),
        remove: overrides.models?.[name] ? () => api.deleteModel(name) : null,
        save: async (target) => {
          if (isNew && !provider.value) throw new Error(t("Choose a connected provider."));
          const ref = isNew ? `${provider.value}/${target}` : target;
          const submittedFields = snapshot();
          await api.putModel(ref, modelBody({
            label: label.value,
            description: description.value,
            cost: costs ? (cost.value ? Number(cost.value) : null) : value.cost,
            price: readPrice(inputPrice, outputPrice),
            ...effortFields.read(),
            context_window: readNumber(contextWindow),
            connections: connections.read(),
            strengths: strengthsBody(strengths.read(), originalStrengths),
          }));
          savedFields = submittedFields;
          return isNew ? { hash: modelHash(ref) } : { refresh: SAVED };
        },
      });
      return { body: form, isDirty };
    },
  });
}
