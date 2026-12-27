// Settings as one list: each row has a name, the state it is really in and its control, and opens in place. A line under
// the name is for what the name cannot say; what only some need is behind the row's (i) or in a fold.

import { el } from "../core/dom.js";
import { t } from "../core/i18n.js";
import { icon } from "./icons.js";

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
 * One setting: its name, at most a line about it, and on the right the state and the control.
 * @param {object} options
 * @param {string} options.title
 * @param {string|Node|null} [options.description]
 * @param {string|Node|null} [options.info] shown when the (i) beside the name is pressed
 * @param {boolean} [options.sub] the row sits under a group heading, so its own heading is one level lower
 * @returns {HTMLElement & {
 *   setDescription: (text: string|Node|Array|null) => void, setDetail: (text: string|Node|null) => void,
 *   setInfo: (text: string|Node|Array|null) => void, setToggle: (button: HTMLButtonElement|null) => void,
 *   setSide: (...nodes: any[]) => void, setError: (text: string) => void, setNote: (text: string) => void,
 *   setPanel: (node: Node|null) => void, showPanel: (open: boolean) => void }}
 */
export function settingRow({ title, description = null, info = null, sub = false }) {
  const about = el("p", { class: "setting-row-description" }, description);
  const detail = el("div", { class: "setting-row-detail" });
  const more = el("div", { class: "setting-row-info", hidden: true });
  const infoButton = el("button", { class: "setting-info", type: "button", "aria-expanded": "false", "aria-label": t`About: ${title}`, onclick: () => {
    more.hidden = !more.hidden;
    infoButton.setAttribute("aria-expanded", String(!more.hidden));
  } }, icon("info", { size: 15 }));
  const name = el("div", { class: "setting-row-name" }, el(sub ? "h3" : "h2", { class: "setting-row-title" }, title), infoButton);
  let toggle = null;
  // The text opens the row too: it is a larger thing to press than the arrow.
  const text = el("div", { class: "setting-row-text", onclick: (event) => {
    if (toggle && !event.target.closest?.("a, button") && !globalThis.getSelection?.()?.toString()) toggle.click();
  } }, name, about, detail);
  const side = el("div", { class: "setting-row-side" });
  const error = el("p", { class: "error", role: "alert" });
  const note = el("p", { class: "small muted setting-row-note", role: "status" });
  const panel = el("div", { class: "setting-panel", hidden: true });
  const row = el("section", { class: "setting-row", "aria-label": title },
    el("div", { class: "setting-row-head" },
      text, side),
    more, panel, error, note);
  const fill = (node, nodes) => node.replaceChildren(...nodes.flat().filter((item) => item !== null && item !== undefined && item !== false));
  const setInfo = (...nodes) => {
    fill(more, nodes);
    infoButton.hidden = !nodes.some(Boolean);
  };
  setInfo(info);
  return Object.assign(row, {
    setInfo,
    setToggle: (button) => {
      toggle = button;
      text.className = button ? "setting-row-text can-open" : "setting-row-text";
    },
    setDescription: (...nodes) => fill(about, nodes),
    setDetail: (...nodes) => fill(detail, nodes),
    setSide: (...nodes) => fill(side, nodes),
    setError: (text) => { error.textContent = text; },
    setNote: (text) => { note.textContent = text; },
    setPanel: (...nodes) => fill(panel, nodes),
    showPanel: (open) => { panel.hidden = !open; },
  });
}

/** The arrow at the end of a row that opens it. `onChange` gets the wanted state; `setOpen` shows it. */
export function openButton(title, onChange) {
  let open = false;
  const button = el("button", { class: "btn btn-icon setting-open", type: "button", onclick: () => onChange(!open) }, icon("chevron-down", { size: 16 }));
  button.setOpen = (next) => {
    open = next;
    button.setAttribute("aria-expanded", String(next));
    button.setAttribute("aria-label", `${next ? t("Close") : t("Open")}: ${title}`);
  };
  button.setOpen(false);
  return button;
}

/** Names and values in two columns. A `control` takes the whole line on a phone. */
export const factList = (items) => el("dl", { class: "setting-facts" }, items.filter(Boolean).flatMap(({ name, value, control = false }) => [
  el("dt", { class: control ? "is-control" : null }, name), el("dd", { class: control ? "is-control" : null }, value)]));

/** Something few people open, with its value now on the closed line. */
export function fold(title, value, ...nodes) {
  const now = el("span", { class: "setting-fold-value" }, value);
  const node = el("details", { class: "setting-more" }, el("summary", {}, title, now), el("div", { class: "setting-more-body" }, nodes));
  return Object.assign(node, { setValue: (text) => { now.textContent = text; } });
}

export const noteList = (lines) => el("ul", { class: "setting-notes" }, lines.map((text) => el("li", {}, text)));
export const howItWorks = (lines, ...nodes) => fold(t("How it works"), null, noteList(lines), ...nodes);

/** The state a setting is in, in words, where no switch shows it: "Off", "Needs a model". */
export const stateText = (text, tone = null) => el("span", { class: tone ? `setting-state is-${tone}` : "setting-state" }, text);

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
  row.setSide(el("span", { class: "setting-state", role: "status", "aria-busy": "true" }, t("Loading…")));
  load().then((value) => {
    if (row.isConnected) show(value);
  }, (error) => {
    if (!row.isConnected) return;
    row.setSide(el("button", { class: "btn btn-sm", type: "button", onclick: () => loadRow(row, load, show) }, t("Retry")));
    row.setError(t`Could not load the setting: ${error.message}`);
  });
}

/**
 * A row that is only on or off. It is saved at once, and shows the value the server has.
 * @param {object} options
 * @param {() => Promise<boolean>} options.load
 * @param {(value: boolean) => Promise<boolean>} options.save resolves with the saved value
 */
export function toggleRow({ title, description, info, load, save }) {
  const row = settingRow({ title, description, info });
  row.classList.add("has-switch");
  loadRow(row, load, (initial) => {
    const control = switchControl({
      label: title,
      onChange: async (wanted) => {
        row.setError("");
        control.disabled = true;
        try {
          control.setChecked(await save(wanted));
        } catch (error) {
          // The server's message is shown as is, and the switch stays where it was.
          row.setError(error.message);
        } finally {
          control.disabled = false;
        }
      },
    });
    control.setChecked(initial);
    row.setSide(control);
  });
  return row;
}

/**
 * A row that shows a value and opens a form in place to change it.
 * @param {object} options
 * @param {() => Promise<object>} options.load
 * @param {(data: object) => string|Node|null} options.value the value shown on the right
 * @param {(data: object, saved: (data: object, note?: string) => void) => Node|null} options.form null: nothing to change
 * @param {(row: HTMLElement, data: object) => void} [options.onShow] runs each time new data is shown
 * @param {boolean} [options.open] the form is open from the start
 */
export function formRow({ title, description, info, sub = false, open = false, load, value, form, onShow = () => {} }) {
  const row = settingRow({ title, description, info, sub });
  loadRow(row, load, (initial) => {
    // Closing only hides the form: what is being typed is still there when it opens again.
    const setOpen = (next) => {
      button.setOpen(next);
      row.showPanel(next);
    };
    const button = openButton(title, setOpen);
    const show = (data, note = "") => {
      const node = form(data, saved);
      row.setPanel(node);
      row.setNote(note);
      row.setSide(value(data), node ? button : null);
      row.setToggle(node ? button : null);
      onShow(row, data);
    };
    const saved = (next, note = t("Saved.")) => {
      show(next, note);
      setOpen(false);
      button.focus();
    };
    show(initial);
    if (open) setOpen(true);
  });
  return row;
}
