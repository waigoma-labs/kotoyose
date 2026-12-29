import { el } from "../core/dom.js";
import { newFolderPath } from "../core/folder-path.js";
import { t } from "../core/i18n.js";
import { icon } from "./icons.js";

function button(label, action, role = "") {
  return el("button", { class: `btn btn-sm path-entry${role ? ` ${role}` : ""}`, type: "button", onclick: action }, label);
}

function iconButton(name, label, action, props = {}) {
  return el("button", {
    class: "btn btn-sm path-entry path-nav path-icon", type: "button", "aria-label": label, title: label, onclick: action, ...props,
  }, icon(name, { size: 16 }));
}

function entryRow(entry, action) {
  return el("button", { class: "folder-row", type: "button", title: entry.path, onclick: action },
    entry.is_dir ? el("span", { class: "folder-row-icon", "aria-hidden": "true" }) : null, entry.name);
}

/**
 * Render a folder listing using the required loader. A listing can supply `current` or `path`, and either
 * `entries` or separate `directories` and `files` arrays. An empty start path asks the loader for its first listing.
 * `createFolder(path)` resolves to the made folder's `{ path }` and adds the button for a new folder; it may be told
 * per listing by `canCreate(path)`. The new folder is opened, or handed to `onCreated`.
 * @returns {{ node: HTMLElement, load: (path: string) => Promise<void>, focus: () => void }}
 */
export function folderBrowser({
  loader, start = "", initialPath, directories = true, onChoose, chooseLabel = t("Choose this folder"),
  chooseNote, createFolder = null, canCreate = () => true, onCreated = null, startLabel = t("Roots"), recover, pathLabel = (path) => path,
}) {
  const pathInput = el("input", {
    type: "text", class: "input input-mono path-picker-input", "aria-label": t("Current folder"), placeholder: t("Type a path"),
    autocomplete: "off", spellcheck: "false",
  });
  const pathError = el("span", { class: "path-picker-error", role: "alert" });
  const location = el("div", { class: "path-picker-location" }, pathInput, pathError,
    el("button", { type: "button", class: "path-picker-go", "aria-label": t("Open this path"), title: t("Open this path"), onclick: goTyped }, "→"));
  const status = el("p", { class: "hint", role: "status" });
  const navigation = el("div", { class: "path-picker-nav" });
  const note = el("span", { class: "path-choose-note", hidden: true });
  const chooseCurrent = button(typeof chooseLabel === "string" ? chooseLabel : "", () => {
    if (!chooseCurrent.disabled) return choose(shown);
  }, "path-choose");
  chooseCurrent.hidden = !directories;
  chooseCurrent.disabled = true;
  const choice = el("footer", { class: "path-picker-choice" }, note, chooseCurrent);
  const tools = el("div", { class: "path-picker-tools" }, navigation, choice);
  const rows = el("div", { class: "path-picker-rows" });
  const naming = newFolderFields();
  const entries = el("div", { class: "path-picker-entries" }, tools, naming.node, rows);
  const node = el("section", { class: "card card-body stack path-picker-panel", tabindex: "-1" }, location, status, entries);
  let shown = "";
  let generation = 0;
  let choosing = false;

  function clearPathError() {
    if (!pathError.textContent) return;
    pathError.textContent = "";
    pathInput.removeAttribute("aria-invalid");
    pathInput.setAttribute("title", shown);
  }

  function goTyped() {
    const typed = pathInput.value.trim();
    if (!typed || (shown && typed === pathLabel(shown))) return;
    return load(typed, { typed: true });
  }

  /** The name of a new folder in the one shown; opened by the button in the toolbar. */
  function newFolderFields() {
    const input = el("input", {
      type: "text", class: "input", "aria-label": t("New folder name"), placeholder: t("New folder name"), autocomplete: "off", spellcheck: "false",
    });
    const problem = el("p", { class: "hint is-error", role: "alert" });
    const create = button(t("Create"), submit);
    const form = el("div", { class: "inline-form" }, input, create);
    const fields = el("div", { class: "path-new-folder", hidden: true });
    const show = (open) => {
      fields.hidden = !open;
      fields.replaceChildren(...(open ? [form, problem] : []));
      problem.textContent = "";
      if (open) input.focus();
      else input.value = "";
    };
    async function submit() {
      const name = input.value.trim();
      const parent = shown;
      const run = generation;
      if (!name || !parent || create.disabled) return;
      create.disabled = input.disabled = true;
      problem.textContent = "";
      try {
        const { path } = await createFolder(newFolderPath(parent, name));
        if (run !== generation) return;
        await (onCreated ?? load)(path);
        show(false);
      } catch (error) {
        problem.textContent = error.message;
      } finally {
        create.disabled = input.disabled = false;
      }
    }
    input.addEventListener("keydown", (event) => {
      if (event.isComposing || (event.key !== "Enter" && event.key !== "Escape")) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "Enter") return submit();
      show(false);
      navigation.querySelector("button")?.focus();
    });
    return { node: fields, show, toggle: () => show(fields.hidden) };
  }

  async function choose(path) {
    if (choosing || !path) return;
    const run = generation;
    choosing = true;
    chooseCurrent.disabled = true;
    status.textContent = "";
    status.classList.remove("is-error");
    try {
      await onChoose?.(path);
    } catch (error) {
      if (run !== generation) return;
      status.textContent = error.message;
      status.classList.add("is-error");
    } finally {
      choosing = false;
      chooseCurrent.disabled = !shown;
    }
  }

  async function load(path, { typed = false, fallback = false } = {}) {
    const run = ++generation;
    if (!typed) {
      if (node.contains(document.activeElement)) node.focus();
      shown = "";
      chooseCurrent.disabled = true;
      note.hidden = true;
      status.classList.remove("is-error");
      status.textContent = t("Loading…");
      navigation.replaceChildren();
      rows.replaceChildren();
      naming.show(false);
    }
    clearPathError();
    try {
      const data = await loader(path);
      if (run !== generation) return;
      shown = data.current || data.path || "";
      pathInput.value = shown ? pathLabel(shown) : "";
      pathInput.setAttribute("title", shown);
      pathInput.scrollLeft = pathInput.scrollWidth;
      const items = data.entries || [
        ...(data.directories || []).map((entry) => ({ ...entry, is_dir: true })),
        ...(data.files || []),
      ];
      status.classList.remove("is-error");
      status.textContent = items.length === 0 ? t("No folders here.") : (data.truncated ? t("The list is truncated. Type a path to go further.") : "");

      chooseCurrent.disabled = !shown || choosing;
      note.hidden = true;
      if (directories && shown) {
        const hint = chooseNote?.(shown);
        note.hidden = !hint;
        note.textContent = hint ?? "";
        chooseCurrent.textContent = typeof chooseLabel === "function" ? chooseLabel(shown) : chooseLabel;
        chooseCurrent.setAttribute("title", hint ?? "");
      }
      naming.show(false);
      navigation.replaceChildren(...(shown ? [
        iconButton("home", startLabel, () => load(start)),
        iconButton("folder-up", t("Parent folder"), () => load(data.parent), { disabled: !data.parent }),
        createFolder && canCreate(shown) ? iconButton("folder-plus", t("New folder"), naming.toggle) : null,
      ].filter(Boolean) : []));
      rows.replaceChildren(...items.filter((entry) => entry.is_dir || !directories).map((entry) =>
        entryRow(entry, () => entry.is_dir ? load(entry.path) : choose(entry.path))));
      entries.scrollTop = rows.scrollTop = 0;
      if (document.activeElement === node) entryButtons()[0]?.focus();
    } catch (error) {
      if (run !== generation) return;
      if (typed) {
        pathError.textContent = error.message;
        pathInput.setAttribute("aria-invalid", "true");
        pathInput.setAttribute("title", error.message);
        return;
      }
      if (fallback && [400, 403, 404].includes(error.status)) {
        await load(start);
        return;
      }
      status.classList.add("is-error");
      status.textContent = recover ? t`Could not browse: ${error.message}` : error.message;
      if (recover) {
        const home = button(recover.label, () => load(recover.path));
        rows.replaceChildren(home);
        if (document.activeElement === node) home.focus();
      }
    }
  }

  function entryButtons() {
    return [...entries.querySelectorAll("button")].filter((item) => !item.hidden && !item.disabled && !item.closest("[hidden]"));
  }

  pathInput.addEventListener("input", clearPathError);
  pathInput.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || event.isComposing) return;
    // The inline browser can be inside the chat composer form.
    event.preventDefault();
    event.stopPropagation();
    return goTyped();
  });
  node.addEventListener("keydown", (event) => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    if (event.target?.tagName === "INPUT") return;
    event.preventDefault();
    event.stopPropagation();
    const buttons = entryButtons();
    const index = buttons.indexOf(document.activeElement);
    const next = event.key === "ArrowDown" ? index + 1 : (index < 0 ? buttons.length - 1 : index - 1);
    buttons[Math.max(0, Math.min(next, buttons.length - 1))]?.focus();
  });

  const first = initialPath ?? start;
  load(first, { fallback: first !== start });
  return { node, load: (path) => load(path), focus: () => pathInput.focus() };
}
