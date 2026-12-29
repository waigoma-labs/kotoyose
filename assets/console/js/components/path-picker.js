import { api } from "../core/api.js";
import { el } from "../core/dom.js";
import { t } from "../core/i18n.js";
import { folderBrowser } from "./folder-browser.js";
import { folderDialogButton } from "./folder-dialog.js";

const browseServer = (path) => api.browse(path);
const createOnServer = (path) => api.createFolder(path);
const recoverServer = { label: t("Go to home folder"), path: "~" };

/**
 * Wrap a path input with a Browse button. The explicit initialPath overrides the typed value.
 * Choosing writes the input and dispatches input and change unless the caller handles onChoose.
 * @param {HTMLInputElement} input
 * @param {object} [options] Folder browser options, plus title, where, browseWhere and buttonLabel.
 * @returns {HTMLElement}
 */
export function pathPicker(input, {
  directories = false, loader = browseServer, recover = recoverServer,
  title, where = title === undefined && loader === browseServer ? t("on this machine") : null,
  browseWhere = t("server paths"), startLabel = loader === browseServer ? t("Home folder") : undefined,
  createFolder = directories && loader === browseServer ? createOnServer : null, ...options
} = {}) {
  const label = input.getAttribute("aria-label");
  return folderDialogButton(input, {
    ...options, directories, loader, recover, title, where, startLabel, createFolder,
    accessibleLabel: label ? t`Browse ${browseWhere} for ${label}` : null,
  }).node;
}

/**
 * Browse a place's directories inline. The caller applies the choice in onChoose.
 * @returns {HTMLElement} The Browse button and its expandable folder browser.
 * @throws {TypeError} If onChoose is missing or is not a function.
 */
export function placePathPicker({
  onChoose, buttonLabel = t("Browse…"), browseWhere = t("server paths"), title = t("Server file browser"),
  loader = browseServer, recover = recoverServer, chooseLabel = t("Choose this folder"),
  startLabel = loader === browseServer ? t("Home folder") : undefined,
  createFolder = loader === browseServer ? createOnServer : null, ...options
} = {}) {
  if (typeof onChoose !== "function") throw new TypeError("placePathPicker requires onChoose to be a function");
  const browse = el("button", {
    class: "btn btn-sm", type: "button", "aria-expanded": "false", "aria-label": t`Browse folders on ${browseWhere}`,
  }, buttonLabel);
  let browser;
  function close() {
    browser.node.remove();
    browser = null;
    browse.setAttribute("aria-expanded", "false");
  }

  browse.addEventListener("click", () => {
    if (browser) {
      close();
      return;
    }
    browser = folderBrowser({ ...options, loader, recover, chooseLabel, startLabel, createFolder, onChoose, directories: true });
    browser.node.setAttribute("aria-label", title);
    browser.node.addEventListener("keydown", (event) => {
      if (event.key !== "Escape" || event.isComposing) return;
      event.preventDefault();
      event.stopPropagation();
      close();
      browse.focus();
    });
    root.append(browser.node);
    browse.setAttribute("aria-expanded", "true");
    browser.node.focus();
  });
  const root = el("div", { class: "path-picker" }, browse);
  return root;
}

export function pathField(label, input, { wide = false, hint, ...pickerOptions } = {}) {
  if (!input.getAttribute("aria-label")) input.setAttribute("aria-label", label);
  return el("div", { class: `field${wide ? " wide" : ""}` },
    el("span", { class: "field-label" }, label), pathPicker(input, pickerOptions), hint);
}
