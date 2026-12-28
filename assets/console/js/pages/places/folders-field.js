// The two folder rows of a place: "Folders" (what sessions may use) and "Default folder" (where work starts).
// A Child place can use the same folders as its Child, which the server keeps in step, or only some of them.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { checkRow, textInput } from "../../components/form.js";
import { pathPicker } from "../../components/path-picker.js";
import { placeFolderLoader } from "../../components/place-folder-loader.js";
import { errorLine, notice } from "../../components/states.js";
import { comparable, folderInside, folderMenu } from "../chat/selection/folder-model.js";
import { isChildMachine, machineBrowsePhrase, machineFolderTitle } from "../library-components/component-model.js";
import { rootsEditor } from "../library-components/roots-editor.js";

const SAME = "same";
const SOME = "some";

const childOf = (on) => (isChildMachine(on) ? on.slice("child:".length) : null);
const code = (path) => el("code", {}, path);
const list = (paths) => paths.flatMap((path, index) => (index ? [", ", code(path)] : [code(path)]));

/**
 * @param {object} options
 * @param {string|null} options.name the saved place; null for a new one
 * @param {object} options.value the saved place's settings
 * @param {string|null} options.browse the catalog's `browse` for the saved place
 * @param {object[]} options.children `GET /admin/children`; each `auto` carries `folders` and `following`
 * @returns {{ folders: HTMLElement, defaultFolder: HTMLElement, setMachine: (on: string) => void,
 *   read: () => { cwd: string, roots: string[], sameAsChild: boolean|null } }}
 *   `sameAsChild` is null for the host, and while the Child's folders are not known (the server then keeps what it has)
 */
export function placeFolders({ name, value = {}, browse = null, children = [] }) {
  const savedOn = value.on ?? "host";
  const savedRoots = value.roots || [];
  let on = savedOn;
  const childInfo = () => children.find((child) => child.name === childOf(on));
  const allowed = () => childInfo()?.auto?.folders ?? [];
  const following = name !== null && Boolean(childInfo()?.auto?.following?.includes(name));
  const preferredMode = () => (allowed().length ? SAME : SOME);
  let mode = name === null ? preferredMode() : following ? SAME : SOME;
  // The Default folder this form filled in itself; it is replaced with the machine, a typed one is not.
  let suggested = null;

  const editor = rootsEditor({ place: name, browse, on: savedOn, value: savedRoots });
  const cwd = textInput(value.cwd ?? "", { "aria-label": t("Default folder"), placeholder: "/path/to/folder" });

  const same = el("input", { type: "radio", name: "place-folders", value: SAME });
  const some = el("input", { type: "radio", name: "place-folders", value: SOME });
  const sameLabel = el("span", {});
  const samePaths = el("p", { class: "hint place-folder-paths" });
  const modes = el("div", { class: "place-folder-modes", role: "radiogroup", "aria-label": t("Folders") },
    checkRow(same, sameLabel), samePaths, checkRow(some, t("Only some folders")));
  const drift = el("div", { class: "place-folder-drift" });
  const folders = el("div", { class: "stack place-folders", role: "group", "aria-label": t("Folders") }, drift, modes, editor.node);

  const error = errorLine();
  cwd.setAttribute("aria-describedby", error.id = "place-default-folder-error");
  const addToFolders = el("button", { class: "btn btn-sm", type: "button" }, t("Add it to Folders"));
  const canBrowse = name !== null && folderMenu({ place: { browse } }).canBrowse;
  const defaultFolder = el("div", { class: "stack place-default-folder" },
    canBrowse
      ? pathPicker(cwd, {
        directories: true, loader: placeFolderLoader(name), createFolder: (path) => api.createPlaceFolder(name, path),
        recover: { label: t("Show the place's folders"), path: "" },
        title: machineFolderTitle(savedOn), browseWhere: machineBrowsePhrase(savedOn),
      })
      : cwd,
    error, addToFolders);

  /** The folders in effect, as far as this page knows. */
  const current = () => (mode === SAME ? (allowed().length ? allowed() : savedRoots) : editor.read());

  /** An existing place that does not follow its Child says so when the two differ. */
  function driftNotice() {
    const child = childOf(on);
    const wider = allowed();
    if (name === null || following || !child || on !== savedOn || mode !== SOME || !wider.length) return null;
    const own = editor.read();
    const outside = own.filter((path) => !folderInside(path, wider));
    const missing = wider.some((path) => !folderInside(path, own));
    if (!outside.length && !missing) return null;
    const text = outside.length
      ? [t`${child} does not allow `, ...list(outside), t(".")]
      : [t`${child} now allows `, ...list(wider), t(". This place uses less.")];
    const action = el("button", { class: "btn btn-sm", type: "button" }, t`Same as ${child}`);
    action.addEventListener("click", () => choose(SAME));
    return notice(text, { tone: "info", action });
  }

  function checkDefaultFolder() {
    const path = cwd.value.trim();
    const limits = current();
    const child = childOf(on);
    const refused = child && allowed().length && !folderInside(path, allowed());
    const outside = Boolean(path) && limits.length > 0 && !folderInside(path, limits);
    error.textContent = !outside ? "" : refused ? t`${child} does not allow this folder.` : t("This folder is not in Folders.");
    addToFolders.hidden = !outside || refused || mode === SAME;
    if (outside) cwd.setAttribute("aria-invalid", "true");
    else cwd.removeAttribute("aria-invalid");
  }

  function render() {
    const child = childOf(on);
    modes.hidden = !child;
    same.checked = mode === SAME;
    some.checked = mode === SOME;
    same.disabled = !allowed().length && mode !== SAME;
    sameLabel.textContent = t`Same as ${child}`;
    samePaths.replaceChildren(...(allowed().length ? list(allowed()) : [t`${child} has not reported its folders yet.`]));
    editor.node.hidden = Boolean(child) && mode === SAME;
    drift.replaceChildren(...[driftNotice()].filter(Boolean));
    checkDefaultFolder();
  }

  /** Following a Child: start in its first folder unless the typed folder is one it allows. */
  function suggestDefaultFolder() {
    const typed = cwd.value.trim();
    if (childOf(on) && mode === SAME && allowed().length) {
      if (typed && comparable(typed) !== comparable(suggested ?? "") && folderInside(typed, allowed())) return;
      suggested = allowed()[0];
      cwd.value = suggested;
    } else if (suggested !== null && typed === suggested && on !== savedOn) {
      suggested = null;
      cwd.value = "";
    }
  }

  function choose(next) {
    mode = next;
    // Narrowing starts from what the Child allows, not from an empty list.
    if (mode === SOME && !editor.read().length) allowed().forEach(editor.add);
    suggestDefaultFolder();
    render();
    folders.dispatchEvent(new Event("change", { bubbles: true }));
  }

  same.addEventListener("change", () => choose(SAME));
  some.addEventListener("change", () => choose(SOME));
  cwd.addEventListener("input", checkDefaultFolder);
  cwd.addEventListener("change", checkDefaultFolder);
  for (const type of ["input", "change"]) {
    editor.node.addEventListener(type, () => {
      drift.replaceChildren(...[driftNotice()].filter(Boolean));
      checkDefaultFolder();
    });
  }
  addToFolders.addEventListener("click", () => {
    editor.add(cwd.value.trim());
    render();
    folders.dispatchEvent(new Event("change", { bubbles: true }));
    cwd.focus();
  });
  if (name === null) suggestDefaultFolder();
  render();

  return {
    folders,
    defaultFolder,
    setMachine(next) {
      if (next === on) return;
      on = next;
      mode = on === savedOn && name !== null && !following ? SOME : preferredMode();
      suggestDefaultFolder();
      render();
    },
    read: () => ({
      cwd: cwd.value,
      roots: childOf(on) ? current() : editor.read(),
      sameAsChild: childOf(on) && allowed().length ? mode === SAME : null,
    }),
  };
}
