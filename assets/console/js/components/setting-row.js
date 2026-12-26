// Settings as one list: each row says what happens in a line, shows the state it is really in, and opens in place.

import { el } from "../core/dom.js";

/** A list of `settingRow`s, with an optional heading above it. */
export function settingList(rows, { title = null, description = null, action = null } = {}) {
  const list = el("div", { class: "setting-list" }, rows);
  if (!title) return list;
  return el("section", { class: "setting-group", "aria-label": title },
    el("div", { class: "setting-group-head" },
      el("div", { class: "setting-row-text" },
        el("h2", { class: "setting-group-title" }, title),
        description ? el("p", { class: "setting-row-description" }, description) : null),
      action),
    list);
}

/**
 * One setting: its name, what happens in one line, and on the right the state and the control.
 * @param {object} options
 * @param {string} options.title
 * @param {string|Node|null} [options.description]
 * @param {boolean} [options.sub] the row sits under a group heading, so its own heading is one level lower
 * @returns {HTMLElement & {
 *   setDescription: (text: string|Node|Array|null) => void, setDetail: (text: string|Node|null) => void,
 *   setSide: (...nodes: any[]) => void, setError: (text: string) => void, setNote: (text: string) => void,
 *   setPanel: (node: Node|null) => void, showPanel: (open: boolean) => void }}
 */
export function settingRow({ title, description = null, sub = false }) {
  const about = el("p", { class: "setting-row-description" }, description);
  const detail = el("div", { class: "setting-row-detail" });
  const side = el("div", { class: "setting-row-side" });
  const error = el("p", { class: "error", role: "alert" });
  const note = el("p", { class: "small muted setting-row-note", role: "status" });
  const panel = el("div", { class: "setting-panel", hidden: true });
  const row = el("section", { class: "setting-row", "aria-label": title },
    el("div", { class: "setting-row-head" },
      el("div", { class: "setting-row-text" }, el(sub ? "h3" : "h2", { class: "setting-row-title" }, title), about, detail),
      side),
    panel, error, note);
  const fill = (node, nodes) => node.replaceChildren(...nodes.flat().filter((item) => item !== null && item !== undefined && item !== false));
  return Object.assign(row, {
    setDescription: (...nodes) => fill(about, nodes),
    setDetail: (...nodes) => fill(detail, nodes),
    setSide: (...nodes) => fill(side, nodes),
    setError: (text) => { error.textContent = text; },
    setNote: (text) => { note.textContent = text; },
    setPanel: (...nodes) => fill(panel, nodes),
    showPanel: (open) => { panel.hidden = !open; },
  });
}

/** The state a setting is in, in words: "On", "Off", "Needs a model". */
export const stateText = (text, tone = null) => el("span", { class: tone ? `setting-state is-${tone}` : "setting-state" }, text);
export const onOff = (on) => (on ? stateText("On", "on") : stateText("Off"));

/** An on/off switch. `onChange` gets the wanted value; the switch itself moves only with `setChecked`. */
export function switchControl({ label, checked = false, onChange }) {
  let on = checked;
  const node = el("button", { class: "switch", type: "button", role: "switch", "aria-label": label, onclick: () => onChange(!on) });
  node.setChecked = (next) => {
    on = next;
    node.setAttribute("aria-checked", String(next));
  };
  node.setChecked(checked);
  return node;
}

/** Load a row's value; a failure stays in its row with a Retry, so the other rows still work. */
export function loadRow(row, load, show) {
  row.setError("");
  row.setSide(el("span", { class: "setting-state", role: "status", "aria-busy": "true" }, "Loading…"));
  load().then((value) => {
    if (row.isConnected) show(value);
  }, (error) => {
    if (!row.isConnected) return;
    row.setSide(el("button", { class: "btn btn-sm", type: "button", onclick: () => loadRow(row, load, show) }, "Retry"));
    row.setError(`Could not load the setting: ${error.message}`);
  });
}

/**
 * A row that is only on or off. It is saved at once, and shows the value the server has.
 * @param {object} options
 * @param {() => Promise<boolean>} options.load
 * @param {(value: boolean) => Promise<boolean>} options.save resolves with the saved value
 */
export function toggleRow({ title, description, load, save }) {
  const row = settingRow({ title, description });
  row.classList.add("has-switch");
  loadRow(row, load, (initial) => {
    const state = el("span", { class: "setting-row-state" });
    const control = switchControl({
      label: title,
      onChange: async (wanted) => {
        row.setError("");
        control.disabled = true;
        try {
          show(await save(wanted));
        } catch (error) {
          // The server's message is shown as is, and the switch stays where it was.
          row.setError(error.message);
        } finally {
          control.disabled = false;
        }
      },
    });
    const show = (on) => {
      control.setChecked(on);
      state.replaceChildren(onOff(on));
    };
    show(initial);
    row.setSide(state, control);
  });
  return row;
}

/**
 * A row that shows a value and opens a form in place to change it.
 * @param {object} options
 * @param {() => Promise<object>} options.load
 * @param {(data: object) => string|Node|null} options.value the value shown on the right
 * @param {(data: object, saved: (data: object, note?: string) => void) => Node|null} options.form null: nothing to change
 * @param {string|((data: object) => string)} [options.open] the button that opens the form
 * @param {(row: HTMLElement, data: object) => void} [options.onShow] runs each time new data is shown
 */
export function formRow({ title, description, sub = false, load, value, form, open = "Change", onShow = () => {} }) {
  const row = settingRow({ title, description, sub });
  loadRow(row, load, (initial) => {
    const button = el("button", { class: "btn", type: "button", "aria-expanded": "false" });
    let data = initial;
    const setOpen = (next) => {
      button.setAttribute("aria-expanded", String(next));
      button.textContent = next ? "Close" : typeof open === "function" ? open(data) : open;
      button.setAttribute("aria-label", `${button.textContent}: ${title}`);
      row.showPanel(next);
    };
    const show = (next, note = "") => {
      data = next;
      const node = form(data, saved);
      row.setPanel(node);
      row.setNote(note);
      row.setSide(value(data), node ? button : null);
      onShow(row, data);
    };
    const saved = (next, note = "Saved.") => {
      show(next, note);
      setOpen(false);
      button.focus();
    };
    button.addEventListener("click", () => {
      const next = button.getAttribute("aria-expanded") !== "true";
      // An unsaved edit is dropped on closing: the form always opens with the saved value.
      if (next) show(data);
      setOpen(next);
    });
    show(data);
    setOpen(false);
  });
  return row;
}
