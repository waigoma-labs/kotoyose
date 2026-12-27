// The model chip of the side chat's message box. Its popup is the composer's (selection-popup.js, model-menu.js); only
// what it offers and what a pick does are the side chat's own.

import { icon } from "../../components/icons.js";
import { effortLabel, modelLabel } from "../../components/model-label.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { modelMenu } from "./model-menu.js";
import { modelGroupMemory } from "./selection/model-efforts.js";
import { selectionPopups } from "./selection-popup.js";
import { pickSideModel, sideSelection, sideSetting } from "./side-model.js";

export const SWITCH_NOTE = t("Switching models re-reads the context, so it uses more.");

const nameOf = (option, ref) => modelLabel({ model_ref: ref, label: option?.label });

/** The options as `modelList` takes them, providers in the Host's order. */
function groupsOf(options) {
  const groups = new Map();
  for (const option of options) {
    if (!groups.has(option.provider)) groups.set(option.provider, []);
    groups.get(option.provider).push({
      name: option.model, label: nameOf(option, option.model), older: option.older,
      disabled: Boolean(option.disabled), reason: option.disabled,
    });
  }
  return Array.from(groups, ([provider, models]) => ({ provider, models }));
}

/** `onPick(choice)` with the new choice of side-model.js. */
export function mountSideModelPicker({ onPick }) {
  let model = null;
  let choice = null;
  const groupMemory = modelGroupMemory();
  const popups = selectionPopups();
  const chip = el("button", {
    // Not `data-selection`: that marks the composer's own chips.
    type: "button", class: "chat-selection-chip chat-sidechat-model-chip",
    "aria-haspopup": "dialog", "aria-expanded": "false",
  });
  const node = el("div", { class: "chat-selection-slot chat-sidechat-model" }, chip);

  function menu(ui) {
    const selected = sideSelection(model, choice);
    const optionOf = (ref) => model.options.find((option) => option.model === ref);
    const pick = (ref, effort, connection) => {
      const next = pickSideModel(model, choice, ref, effort, connection);
      ui.close();
      onPick(next);
    };
    return modelMenu(ui, {
      groups: () => groupsOf(model.options),
      memory: groupMemory,
      isCurrent: ({ name }) => selected?.model === name,
      describe: ({ name, reason }) => {
        if (reason) return { detail: reason, title: reason };
        // The narrow popup has room for one note: the main conversation's row says that, its effort shows on the chip.
        const effort = selected?.model === name && selected.effort;
        return { detail: model.main?.model === name ? t("Main conversation") : effort && effortLabel(effort), title: name };
      },
      settings: (ref) => {
        const { efforts, default_effort: standard, connections = [] } = optionOf(ref);
        const setting = sideSetting(model, choice, ref);
        return {
          // "Default" only where the model has no effort of its own to name.
          efforts: efforts.length ? [...(standard && setting.effort ? [] : [null]), ...efforts] : [],
          effort: setting.effort,
          onEffort: (value) => pick(ref, value),
          connections,
          connection: setting.connection,
          onConnection: (value) => pick(ref, undefined, value),
        };
      },
      onSelect: (ref) => pick(ref),
      below: el("p", { class: "chat-menu-note" }, SWITCH_NOTE),
    });
  }

  popups.bind(chip, node, () => ({ name: "model", label: t("Model"), build: menu }));

  let drawn = null;
  return {
    node,
    close: () => popups.dismiss(),
    /** `disabled` while the side chat is being replaced. The open popup follows the choices only when they change. */
    update({ model: next, choice: picked, disabled = false }) {
      const signature = JSON.stringify([next, picked]);
      if (signature !== drawn) {
        drawn = signature;
        popups.dismiss();
        model = next;
        choice = picked;
        node.hidden = !model?.options?.length;
        const selected = sideSelection(model, choice);
        const option = model?.options?.find((item) => item.model === selected?.model);
        const label = selected ? [nameOf(option, selected.model), selected.effort && effortLabel(selected.effort)]
          .filter(Boolean).join(" ") : t("Model");
        chip.replaceChildren(el("span", { class: "chat-chip-label" }, label), icon("chevron-down", { size: 14 }));
        chip.setAttribute("aria-label", t`Side chat model: ${label}`);
        chip.setAttribute("title", t`Side chat model: ${label}`);
      }
      chip.disabled = disabled;
      if (disabled) popups.dismiss();
    },
  };
}
