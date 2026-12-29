// The Memo panel of the side pane and the header's count of open items. It draws the state memo-sync.js gives it and
// reports what the owner did; what was typed and not saved yet lives here, so a new state never takes it away.

import { icon } from "../../components/icons.js";
import { loadingState } from "../../components/states.js";
import { el, preservingFocus } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { openingFocus } from "../../core/touch.js";
import { SEND_KEY, shouldSubmitOnEnter } from "./enter-policy.js";
import { DEFAULT_MEMO_KIND, MEMO_KINDS, MEMO_TEXT_MAX, memoSections, memoSummary } from "./memo-model.js";

/** Enter saves a one-line field; an Enter that confirms an IME conversion does not. */
const isSaveKey = (event) => shouldSubmitOnEnter(event, { sendKey: SEND_KEY.ENTER });
const isComposingKey = (event) => Boolean(event.isComposing) || event.keyCode === 229;

function kindSelect(label, value) {
  const select = el("select", { class: "input chat-memo-kind", "aria-label": label },
    MEMO_KINDS.map((kind) => el("option", { value: kind.id }, kind.label)));
  select.value = value;
  return select;
}

/** A failure said next to what failed; its own class sets it apart from the conversation's errors. */
const memoError = (message) => el("p", { class: "error chat-memo-error", role: "alert" }, message);

const textField = (label, extra = {}) =>
  el("input", { type: "text", class: "input chat-memo-input", maxlength: MEMO_TEXT_MAX, "aria-label": label, ...extra });

/** `onAdd({kind, text})`, `onUpdate(id, change)`, `onRemove(id)` and `onClearDone()` resolve when the Host took it. */
export function mountMemoPanel({ onAdd, onUpdate, onRemove, onClearDone }) {
  let state = { key: null, loading: false, available: false, items: [], open: 0, error: null };
  // Moves with the conversation: what a request of the old one answers no longer applies.
  let generation = 0;
  const editors = new Map();
  const errors = new Map();
  const busy = new Set();
  let adding = false;
  let doneOpen = false;
  // An IME conversion in an editor: redrawing would move the field and break it, so it waits.
  let composing = false;
  let signature = null;

  const addKind = kindSelect(t("Kind of new item"), DEFAULT_MEMO_KIND);
  // A kind picked alone is nothing to lose; the text beside it is.
  addKind.setAttribute("data-unsaved", "own");
  const addInput = textField(t("New memo item"), {
    placeholder: t("Add an item"),
    onkeydown: (event) => {
      if (event.key !== "Enter") return;
      event.preventDefault();
      if (isSaveKey(event)) void add();
    },
  });
  const addButton = el("button", {
    type: "button", class: "chat-quiet-icon chat-memo-add-button", title: t("Add item"), "aria-label": t("Add item"),
    onclick: () => add(),
  }, icon("plus"));
  const addError = el("div");
  // Not a <form>: Enter is handled above, and the composer stays the page's one form.
  const addRow = el("div", { class: "chat-memo-add", role: "group", "aria-label": t("Add to memo") }, addKind, addInput, addButton);
  const list = el("div", { class: "chat-memo-list" });
  const node = el("div", { class: "chat-memo-body", tabindex: "-1" }, addRow, addError, list);

  async function add() {
    const typed = addInput.value;
    const text = typed.trim();
    if (!text || adding || !state.available) return;
    const asked = generation;
    adding = true;
    addError.replaceChildren();
    try {
      await onAdd({ kind: addKind.value, text });
      if (asked === generation && addInput.value === typed) addInput.value = "";
    } catch (error) {
      if (asked !== generation) return;
      addError.replaceChildren(memoError(error.message));
    } finally {
      if (asked === generation) adding = false;
    }
  }

  const rowOf = (id) => Array.from(list.querySelectorAll("li")).find((row) => row.getAttribute("data-focus-key") === id);
  const controls = (name) => Array.from(list.querySelectorAll(name === "chat-memo-check" ? "input" : "button"))
    .filter((control) => control.className.split(" ").includes(name)
      && (doneOpen || !control.closest("details")));

  function focusText(id) {
    const row = rowOf(id);
    Array.from(row?.querySelectorAll("button") ?? [])
      .find((button) => button.className === "chat-memo-text")?.focus();
  }

  /** One request about one item. When its control left the list, the focus goes to the one that took its place. */
  async function act(id, control, send) {
    if (busy.has(id)) {
      render(true);
      return;
    }
    const asked = generation;
    const name = control.className.split(" ").at(-1);
    const position = controls(name).indexOf(control);
    busy.add(id);
    errors.delete(id);
    try {
      await send();
    } catch (error) {
      if (asked === generation) errors.set(id, error.message);
    }
    if (asked !== generation) return;
    busy.delete(id);
    render(true);
    const active = document.activeElement;
    const lost = !active || active === document.body || !active.isConnected
      || (!doneOpen && active.tagName !== "SUMMARY" && Boolean(active.closest?.("details")));
    if (!lost) return;
    const left = controls(name);
    (left[Math.min(position, left.length - 1)] ?? openingFocus(addInput, node)).focus();
  }

  // ── editing ──
  function startEdit(item) {
    const input = textField(t("Item text"));
    input.value = item.text;
    const select = kindSelect(t("Kind"), item.kind);
    const editor = { item, input, select, node: null };
    input.addEventListener("keydown", (event) => {
      if (event.key !== "Enter") return;
      event.preventDefault();
      if (isSaveKey(event)) void save(item.id);
    });
    input.addEventListener("compositionstart", () => { composing = true; });
    input.addEventListener("compositionend", () => {
      composing = false;
      render();
    });
    editor.node = el("div", {
      class: "chat-memo-editor",
      "data-editing": true,
      onkeydown: (event) => {
        if (event.key !== "Escape" || isComposingKey(event)) return;
        // Also keeps the phone drawer around the panel from closing.
        event.preventDefault();
        event.stopPropagation();
        closeEditor(item.id);
      },
    }, input, el("div", { class: "chat-memo-editor-actions" }, select,
      el("button", { type: "button", class: "btn btn-sm btn-primary", onclick: () => save(item.id) }, t("Save")),
      el("button", { type: "button", class: "btn btn-sm", onclick: () => closeEditor(item.id) }, t("Cancel"))));
    editors.set(item.id, editor);
    render(true);
    input.focus();
  }

  function closeEditor(id) {
    editors.delete(id);
    errors.delete(id);
    composing = false;
    render(true);
    focusText(id);
  }

  async function save(id) {
    const editor = editors.get(id);
    if (!editor || busy.has(id)) return;
    const typed = editor.input.value;
    const text = typed.trim();
    // Only what the owner changed is sent, so a change made elsewhere to the other field stays.
    const change = {};
    if (text !== editor.item.text) change.text = text;
    if (editor.select.value !== editor.item.kind) change.kind = editor.select.value;
    if (!text) {
      errors.set(id, t("Enter some text."));
      render(true);
      return;
    }
    if (!Object.keys(change).length) {
      closeEditor(id);
      return;
    }
    const asked = generation;
    busy.add(id);
    errors.delete(id);
    try {
      await onUpdate(id, change);
    } catch (error) {
      if (asked !== generation) return;
      busy.delete(id);
      errors.set(id, error.message);
      render(true);
      return;
    }
    if (asked !== generation) return;
    busy.delete(id);
    if (editors.get(id) !== editor) return;
    // Typed on while the save was on its way: the editor stays for the rest.
    if (editor.input.value !== typed) {
      editor.item = { ...editor.item, ...change };
      return;
    }
    closeEditor(id);
  }

  // ── drawing ──
  function itemRow(item, { removed = false } = {}) {
    const editor = editors.get(item.id);
    const done = item.status === "done";
    const check = el("input", {
      type: "checkbox", class: "chat-memo-check", "aria-label": t`Done: ${item.text}`,
      onchange: () => {
        const status = check.checked ? "done" : "open";
        return act(item.id, check, () => onUpdate(item.id, { status }));
      },
    });
    check.checked = done;
    const remove = el("button", {
      type: "button", class: "chat-quiet-icon chat-memo-delete", title: t("Delete"), "aria-label": t`Delete: ${item.text}`,
      onclick: () => act(item.id, remove, () => onRemove(item.id)),
    }, icon("close"));
    const content = editor ? [editor.node] : [
      el("button", { type: "button", class: "chat-memo-text", title: t("Edit"), onclick: () => startEdit(item) }, item.text),
      item.author === "agent" ? el("span", { class: "chat-memo-author", title: t("Written by the agent") }, t("agent")) : null,
    ];
    const message = errors.get(item.id);
    return el("li", { class: "chat-memo-item", "data-focus-key": item.id, "data-status": item.status },
      removed ? null : el("label", { class: "chat-memo-tick" }, check),
      el("div", { class: "chat-memo-main" }, content,
        removed ? el("p", { class: "hint" }, t("This item was removed elsewhere.")) : null,
        message ? memoError(message) : null),
      removed ? null : remove);
  }

  const itemList = (items, options) => el("ul", { class: "chat-memo-items" }, items.map((item) => itemRow(item, options)));

  function content() {
    const { groups, done } = memoSections(state.items);
    const gone = [...editors.values()].map((editor) => editor.item)
      .filter((item) => !state.items.some((other) => other.id === item.id));
    const parts = [];
    if (state.error) parts.push(memoError(t`Could not load the memo: ${state.error}`));
    if (state.loading) parts.push(loadingState());
    else if (!state.available && !state.error) {
      parts.push(el("p", { class: "hint chat-memo-empty" }, t("The memo is available after the first message.")));
    } else if (state.available && !state.items.length) {
      parts.push(el("p", { class: "hint chat-memo-empty" }, t("Nothing in the memo yet.")));
    }
    if (gone.length) parts.push(itemList(gone, { removed: true }));
    for (const group of groups) {
      const headingId = `chat-memo-${group.kind}`;
      parts.push(el("section", { class: "chat-memo-section", "aria-labelledby": headingId },
        el("h3", { class: "chat-tasks-title", id: headingId }, group.heading), itemList(group.items)));
    }
    if (done.length) {
      // The id "" is the list itself: its error sits by the button.
      const clear = el("button", {
        type: "button", class: "btn btn-sm chat-memo-clear", onclick: () => act("", clear, () => onClearDone()),
      }, t("Clear done"));
      const details = el("details", { class: "chat-memo-done", open: doneOpen },
        el("summary", { class: "chat-memo-done-summary" }, t`Done (${done.length})`),
        itemList(done),
        clear,
        errors.has("") ? memoError(errors.get("")) : null);
      details.addEventListener("toggle", () => { doneOpen = details.open; });
      parts.push(details);
    }
    return parts;
  }

  function render(force = false) {
    const disabled = !state.available;
    for (const control of [addKind, addInput, addButton]) control.disabled = disabled;
    if (composing) {
      if (force) signature = null;
      return;
    }
    const next = JSON.stringify([state.loading, state.available, state.error, state.items]);
    if (!force && next === signature) return;
    signature = next;
    preservingFocus(list, () => list.replaceChildren(...content()));
  }

  function reset() {
    generation += 1;
    editors.clear();
    errors.clear();
    busy.clear();
    adding = false;
    doneOpen = false;
    composing = false;
    signature = null;
    addInput.value = "";
    addKind.value = DEFAULT_MEMO_KIND;
    addError.replaceChildren();
  }

  render();

  return {
    node,
    update(next) {
      if (next.key !== state.key) reset();
      state = next;
      render();
    },
    summary: () => memoSummary(state.open),
  };
}

/** The header's count of open items, a button to the Memo panel; it is not shown while nothing is open. */
export function mountMemoToggle({ onToggle }) {
  const count = el("span", { class: "chat-agents-count mono" });
  const button = el("button", {
    type: "button", class: "btn btn-sm chat-memo-toggle", "aria-controls": "chat-side-pane", "aria-expanded": "false",
    hidden: true, onclick: () => onToggle(button),
  }, icon("list"), el("span", { class: "chat-memo-toggle-label" }, t("Memo")), count);
  return {
    node: button,
    update(open) {
      button.hidden = open <= 0;
      count.textContent = String(open);
      button.setAttribute("aria-label", t`Memo, ${open} open`);
    },
    setShowing: (showing) => button.setAttribute("aria-expanded", String(Boolean(showing))),
  };
}
