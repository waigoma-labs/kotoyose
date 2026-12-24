// The model chip of the side chat's message box and its popup: models grouped by provider, the efforts of the chosen
// one, and what changing it costs. It looks like the composer's model picker and uses its rows; the popup is its own,
// because the composer's belongs to the chat page's one selection.

import { icon } from "../../components/icons.js";
import { effortLabel, modelLabel, providerLabel } from "../../components/model-label.js";
import { el } from "../../core/dom.js";
import { openingFocus } from "../../core/touch.js";
import { emptyLine, menuGroup, menuRow, searchField } from "./selection-menu.js";
import { pickSideModel, sideSelection } from "./side-model.js";

export const SWITCH_NOTE = "Switching models re-reads the context, so it uses more.";
// A short list needs no search box.
const SEARCH_FROM = 9;

const nameOf = (option, ref) => modelLabel({ model_ref: ref, label: option?.label });

/** `onPick(choice)` with the new choice of side-model.js. */
export function mountSideModelPicker({ onPick }) {
  let model = null;
  let choice = null;
  let open = null;
  const chip = el("button", {
    // Not `data-selection`: that marks the composer's own chips.
    type: "button", class: "chat-selection-chip chat-sidechat-model-chip",
    "aria-haspopup": "dialog", "aria-expanded": "false",
  });
  const node = el("div", { class: "chat-selection-slot chat-sidechat-model" }, chip);

  const items = () => [...open.panel.querySelectorAll("button")]
    .filter((button) => button.getAttribute("data-menu-item") != null && !button.disabled);

  function close({ focus = false } = {}) {
    if (!open) return;
    const { panel } = open;
    open = null;
    document.removeEventListener("pointerdown", onOutside, true);
    globalThis.removeEventListener?.("resize", place);
    panel.remove();
    chip.setAttribute("aria-expanded", "false");
    if (focus) chip.focus();
  }

  function onOutside(event) {
    if (!node.contains(event.target)) close();
  }

  // Above the chip and inside the window; on a phone CSS makes it a sheet at the bottom instead.
  function place() {
    const panel = open?.panel;
    const anchor = chip.getBoundingClientRect?.();
    if (!panel || !anchor) return;
    if (globalThis.getComputedStyle?.(panel)?.getPropertyValue("--chat-popup-sheet").trim() === "1") {
      panel.style.removeProperty("left");
      return;
    }
    const viewport = document.documentElement;
    panel.style.top = "auto";
    panel.style.bottom = `${viewport.clientHeight - anchor.top + 8}px`;
    panel.style.maxHeight = `min(var(--chat-popup-max), ${Math.max(0, anchor.top - 16)}px)`;
    const { width } = panel.getBoundingClientRect();
    panel.style.left = `${Math.max(8, Math.min(anchor.left, viewport.clientWidth - 8 - width))}px`;
  }

  function choose(ref, effort) {
    const next = pickSideModel(model, choice, ref, effort);
    close({ focus: true });
    onPick(next);
  }

  function row(option, selected) {
    const checked = selected?.model === option.model;
    const main = model.main?.model === option.model ? "Main conversation" : null;
    return menuRow({
      label: nameOf(option, option.model), detail: option.disabled ?? main, title: option.disabled ?? option.model,
      checked, disabled: Boolean(option.disabled), onSelect: () => choose(option.model),
    }).node;
  }

  function efforts(selected) {
    const option = model.options.find((item) => item.model === selected?.model);
    if (!option?.efforts?.length) return null;
    // "Default" only where the model has no effort of its own to name.
    const values = [...(option.default_effort && selected.effort ? [] : [null]), ...option.efforts];
    const group = menuGroup("Effort", values.map((value) => menuRow({
      label: value ? effortLabel(value) : "Default", checked: (selected.effort ?? null) === value,
      onSelect: () => choose(option.model, value),
    }).node), { radio: true });
    group.classList.add("chat-sidechat-efforts");
    return group;
  }

  function content() {
    const selected = sideSelection(model, choice);
    const search = model.options.length >= SEARCH_FROM ? searchField("Search models") : null;
    const list = el("div", { class: "chat-menu-list chat-model-list", role: "radiogroup", "aria-label": "Models" });
    const openOlder = new Set();
    function render() {
      const query = search?.input.value.trim().toLowerCase() ?? "";
      const groups = new Map();
      for (const option of model.options) {
        const shown = [option.model, nameOf(option, option.model), option.provider]
          .some((value) => value?.toLowerCase().includes(query));
        if (shown) groups.set(option.provider, [...(groups.get(option.provider) ?? []), option]);
      }
      list.replaceChildren(...Array.from(groups, ([provider, options]) => {
        // As in the composer: older models sit behind a toggle unless a search or the current choice needs them.
        const older = options.filter((option) => option.older);
        const latest = options.filter((option) => !option.older);
        const expanded = query !== "" || !latest.length || openOlder.has(provider)
          || older.some((option) => option.model === selected?.model);
        const toggle = latest.length && older.length ? el("button", {
          type: "button", class: "chat-menu-older", "data-menu-item": "", "aria-expanded": String(expanded),
          onclick: () => {
            if (openOlder.has(provider)) openOlder.delete(provider);
            else openOlder.add(provider);
            render();
            place();
          },
        }, el("span", { class: "chat-menu-older-label" }, "Older"), icon("chevron-right", { size: 12 })) : null;
        return menuGroup(providerLabel(provider), [
          ...latest.map((option) => row(option, selected)), toggle,
          ...(expanded ? older.map((option) => row(option, selected)) : []),
        ]);
      }));
      if (!groups.size) list.replaceChildren(emptyLine("No matches"));
    }
    search?.input.addEventListener("input", render);
    render();
    return {
      focus: search?.input ?? null,
      nodes: [search?.node, list, efforts(selected), el("p", { class: "chat-menu-note" }, SWITCH_NOTE)].filter(Boolean),
    };
  }

  function onKeydown(event) {
    if (event.key === "Escape") {
      // Only the popup closes, not the pane around it.
      event.preventDefault();
      event.stopPropagation?.();
      close({ focus: true });
      return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    event.preventDefault();
    const all = items();
    if (!all.length) return;
    const current = all.indexOf(document.activeElement);
    const step = event.key === "ArrowDown" ? 1 : -1;
    all[current < 0 ? (step > 0 ? 0 : all.length - 1) : (current + step + all.length) % all.length].focus();
  }

  function show() {
    const { nodes, focus } = content();
    const panel = el("div", {
      class: "chat-selection-popup chat-selection-popup--side-model", role: "dialog", "aria-label": "Model", tabindex: "-1",
    }, el("div", { class: "chat-selection-main" }, nodes));
    panel.addEventListener("keydown", onKeydown);
    panel.addEventListener("focusout", (event) => {
      if (open?.panel === panel && event.relatedTarget && !node.contains(event.relatedTarget)) close();
    });
    node.append(panel);
    open = { panel };
    chip.setAttribute("aria-expanded", "true");
    document.addEventListener("pointerdown", onOutside, true);
    globalThis.addEventListener?.("resize", place);
    place();
    const checked = items().find((item) => item.getAttribute("aria-checked") === "true") ?? items()[0] ?? panel;
    (focus ? openingFocus(focus, checked) : checked).focus();
  }

  chip.addEventListener("click", () => (open ? close({ focus: true }) : show()));
  chip.addEventListener("keydown", (event) => {
    if (open && event.key === "Escape") onKeydown(event);
  });

  let drawn = null;
  return {
    node,
    close,
    /** `disabled` while the side chat is being replaced. The open popup follows the choices only when they change. */
    update({ model: next, choice: picked, disabled = false }) {
      const signature = JSON.stringify([next, picked]);
      if (signature !== drawn) {
        drawn = signature;
        close();
        model = next;
        choice = picked;
        node.hidden = !model?.options?.length;
        const selected = sideSelection(model, choice);
        const option = model?.options?.find((item) => item.model === selected?.model);
        const label = selected ? [nameOf(option, selected.model), selected.effort && effortLabel(selected.effort)]
          .filter(Boolean).join(" ") : "Model";
        chip.replaceChildren(el("span", { class: "chat-chip-label" }, label), icon("chevron-down", { size: 14 }));
        chip.setAttribute("aria-label", `Side chat model: ${label}`);
        chip.setAttribute("title", `Side chat model: ${label}`);
      }
      chip.disabled = disabled;
      if (disabled) close();
    },
  };
}
