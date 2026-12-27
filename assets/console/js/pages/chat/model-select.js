// The model choice of a form: a field naming the chosen model, which opens the composer's model list in a popup.
// A hidden <select> holds the value, so `change`, the unsaved-work detection (core/unsaved.js) and effort inputs see
// it as they would any select.
import { modelList } from "./model-list.js";
import { menuRow, moveByArrow, searchField } from "./selection-menu.js";
import { modelGroups, providerLabel } from "./selection/selection-model.js";
import { selectInput } from "../../components/form.js";
import { icon } from "../../components/icons.js";
import { modelChoices, modelLabel } from "../../components/model-label.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { findModel, notOfferedNote } from "../../core/model-catalog.js";
import { openingFocus } from "../../core/touch.js";

const DEFAULT_LABEL = t("Default");
const MARGIN = 8;
const GAP = 4;
const WIDTH = 248;
const HEIGHT = 380;
/** Less room than this on both sides of the field: the popup covers the field instead. */
const MIN_HEIGHT = 240;

let popupIds = 0;

/**
 * Where a popup goes beside the field `anchor` in a window of `viewport` size: below it when it fits there or there is
 * more room than above, else above it.
 * @returns {{ left: number, width: number, top: number|null, bottom: number|null, maxHeight: number }} `top` or
 *   `bottom` is null; both are distances from that edge of the window
 */
export function popupPlacement(anchor, viewport) {
  const width = Math.min(Math.max(anchor.width, WIDTH), viewport.width - 2 * MARGIN);
  const left = Math.max(MARGIN, Math.min(anchor.left, viewport.width - MARGIN - width));
  const wanted = Math.min(HEIGHT, viewport.height - 2 * MARGIN);
  const above = anchor.top - MARGIN - GAP;
  const below = viewport.height - anchor.bottom - MARGIN - GAP;
  if (Math.max(above, below) < Math.min(MIN_HEIGHT, wanted)) {
    return { left, width, top: null, bottom: MARGIN, maxHeight: wanted };
  }
  return below >= wanted || below >= above
    ? { left, width, top: anchor.bottom + GAP, bottom: null, maxHeight: Math.min(wanted, below) }
    : { left, width, top: null, bottom: viewport.height - anchor.top + GAP, maxHeight: Math.min(wanted, above) };
}

/** What the field says about the stored value; `missing` marks one the loaded catalog does not know. */
function describe(catalog, value) {
  const model = findModel(catalog, value);
  if (model) {
    const notOffered = notOfferedNote(model);
    return {
      name: modelLabel(model), provider: providerLabel(model.provider ?? value.split("/")[0]),
      note: notOffered && t("Not offered"), hint: notOffered,
    };
  }
  if (catalog?.combos?.some(({ name }) => name === value)) return { name: value, provider: t("Combo") };
  // Before the catalog has loaded, nothing can be called missing.
  if (!catalog?.models) return { name: value };
  return { name: value, note: t("Not available"), hint: t("This model is no longer in the catalog"), missing: true };
}

/**
 * A model or combo chooser for a form. An empty value is Default; a stored value the catalog does not know is kept
 * and shown as not available.
 * @param {object} options
 * @param {object} options.catalog what can be chosen
 * @param {string|null} [options.value]
 * @param {string} options.label names the field and its popup
 * @param {string} [options.placeholder] where a model must be chosen: shown while none is, instead of offering Default
 * @param {{ value: string, label: string }} [options.other] a last row, always shown, for a model the list lacks
 * @returns {{ node: HTMLElement, input: HTMLSelectElement, trigger: HTMLButtonElement }} read `input.value` and listen
 *   for `change` on `input`; label and disable `trigger`
 */
export function modelSelect({ catalog, value, label, placeholder, other }) {
  const emptyLabel = placeholder ?? DEFAULT_LABEL;
  const input = selectInput(value ?? "", [
    { value: "", label: emptyLabel }, ...modelChoices(catalog), ...(other ? [other] : []),
  ], { hidden: true });
  const describeValue = (current) => {
    if (!current) return { name: emptyLabel };
    return current === other?.value ? { name: other.label } : describe(catalog, current);
  };
  const popupId = `model-select-popup-${++popupIds}`;
  const trigger = el("button", {
    type: "button", class: "input model-select-trigger", "aria-haspopup": "dialog", "aria-expanded": "false",
    onclick: () => (popup ? close() : open()),
  });
  const node = el("div", { class: "model-select" }, input, trigger);
  let popup = null;
  let scrim = null;

  function show() {
    const { name, provider, note, hint } = describeValue(input.value);
    trigger.replaceChildren(...[
      el("span", { class: "model-select-name" }, name),
      provider && el("span", { class: "model-select-provider" }, provider),
      note && el("span", { class: "model-select-note" }, `· ${note}`),
      icon("chevron-down", { size: 14 }),
    ].filter(Boolean));
    trigger.setAttribute("aria-label", `${label}: ${[name, provider, note].filter(Boolean).join(", ")}`);
    trigger.setAttribute("title", hint || input.value || name);
  }

  function choose(next) {
    close();
    if (next === input.value) return;
    input.value = next;
    show();
    for (const type of ["input", "change"]) input.dispatchEvent(new Event(type, { bubbles: true }));
  }

  const isSheet = () => globalThis.getComputedStyle?.(popup)?.getPropertyValue("--chat-popup-sheet").trim() === "1";

  function position() {
    // CSS owns the phone breakpoint and makes the popup a bottom sheet there.
    if (isSheet()) {
      for (const name of ["left", "top", "bottom", "width", "max-height"]) popup.style.removeProperty(name);
      return;
    }
    const anchor = trigger.getBoundingClientRect?.();
    if (!anchor) return;
    const { clientWidth, clientHeight } = document.documentElement;
    const { left, width, top, bottom, maxHeight } = popupPlacement(anchor, { width: clientWidth, height: clientHeight });
    popup.style.setProperty("left", `${left}px`);
    popup.style.setProperty("width", `${width}px`);
    popup.style.setProperty("top", top === null ? "auto" : `${top}px`);
    popup.style.setProperty("bottom", bottom === null ? "auto" : `${bottom}px`);
    popup.style.setProperty("max-height", `${maxHeight}px`);
  }

  // The dialog may be gone with the popup still open (the page moved on): the next event lets go of it.
  function reposition(event) {
    if (!node.isConnected) dismiss();
    // Scrolling the list itself moves nothing; a resize's target is the window, not a node.
    else if (!(event.target instanceof Node && popup.contains(event.target))) position();
  }

  function onOutsidePointer(event) {
    // A click on the field's label is a click on the field, which closes the popup itself.
    const own = event.target.closest?.("label")?.getAttribute("for");
    if (!node.contains(event.target) && !(own && own === trigger.getAttribute("id"))) dismiss();
  }

  function dismiss() {
    if (!popup) return;
    document.removeEventListener("pointerdown", onOutsidePointer, true);
    globalThis.removeEventListener?.("resize", reposition);
    globalThis.removeEventListener?.("scroll", reposition, true);
    popup.remove();
    scrim.remove();
    popup = scrim = null;
    trigger.setAttribute("aria-expanded", "false");
    trigger.removeAttribute("aria-controls");
  }

  function close() {
    dismiss();
    trigger.focus({ preventScroll: true });
  }

  function open() {
    const current = input.value;
    const search = searchField(t("Search models"));
    // Each opening starts from the chosen model's provider; folding is remembered while it is open.
    const folded = new Map();
    const groups = modelGroups(catalog);
    const listed = groups.some((group) => group.models.some(({ name }) => name === current));
    const option = (name, text, title) => menuRow({
      label: text, title, checked: current === name, onSelect: () => choose(name),
    }).node;
    const leading = (matches) => {
      const rows = [placeholder === undefined && matches(DEFAULT_LABEL) && option("", DEFAULT_LABEL, DEFAULT_LABEL)];
      // A stored model the list does not offer still shows, so the choice is never out of sight.
      const held = current && !listed && current !== other?.value ? describe(catalog, current) : null;
      if (held && matches(current, held.name)) {
        rows.push(menuRow({
          label: held.name, detail: held.note, title: held.hint || current, checked: true, disabled: held.missing,
          onSelect: () => choose(current),
        }).node);
      }
      return rows;
    };
    const { list, reveal } = modelList({
      search: search.input, groups: () => groups, leading,
      trailing: () => (other ? [option(other.value, other.label, other.label)] : []),
      row: ({ name, label: text }) => option(name, text, name),
      isCurrent: ({ name }) => name === current,
      memory: { get: (id) => folded.get(id) ?? null, remember: (id, state) => folded.set(id, state) },
    });
    popup = el("div", {
      class: "chat-selection-popup chat-selection-popup--model model-select-popup", id: popupId,
      role: "dialog", "aria-label": label, tabindex: "-1",
    }, search.node, list);
    // What is typed to search is not an edit of the form around the popup.
    for (const type of ["input", "change"]) popup.addEventListener(type, (event) => event.stopPropagation());
    popup.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        // Only the popup closes, not the dialog around it.
        event.preventDefault();
        event.stopPropagation();
        close();
        return;
      }
      moveByArrow(event, popup);
    });
    // A phone's sheet dims the page: this takes the tap there, so it never reaches Save or a field behind.
    scrim = el("div", { class: "model-select-scrim", "aria-hidden": "true", onclick: close });
    node.append(scrim, popup);
    trigger.setAttribute("aria-expanded", "true");
    trigger.setAttribute("aria-controls", popupId);
    position();
    reveal();
    document.addEventListener("pointerdown", onOutsidePointer, true);
    globalThis.addEventListener?.("resize", reposition);
    globalThis.addEventListener?.("scroll", reposition, true);
    openingFocus(search.input, popup).focus();
  }

  trigger.addEventListener("keydown", (event) => {
    if (event.key === "ArrowDown" && !popup) {
      event.preventDefault();
      open();
    } else if (event.key === "Escape" && popup) {
      event.preventDefault();
      event.stopPropagation();
      close();
    }
  });
  // Tabbing away closes the popup and leaves the focus where it went. A press on something that takes no focus of its
  // own (the label, the phone's scrim) hands it to the dialog around the field: those are answered by their click.
  node.addEventListener("focusout", (event) => {
    const next = event.relatedTarget;
    if (popup && next && !node.contains(next) && !next.contains(node)) dismiss();
  });
  show();
  return { node, input, trigger };
}
