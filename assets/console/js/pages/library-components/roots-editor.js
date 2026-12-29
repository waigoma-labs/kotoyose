// The folders of a place, one path per row. Type the first path, then use Browse… where available to choose a
// folder within the place's saved folders on that machine.

import { placeFolderLoader } from "../../components/place-folder-loader.js";
import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { pathListEditor } from "../../components/path-list-editor.js";
import { folderMenu } from "../chat/selection/folder-model.js";
import { machineBrowsePhrase, machineFolderTitle } from "./component-model.js";


/**
 * @param {object} options
 * @param {string|null} options.place the saved place's name; null for a new place (nothing to browse yet)
 * @param {string|null} options.browse the catalog's `browse` for the place
 * @param {string} [options.on] the place's machine ("host" or "child:<name>"), which names the folder picker
 * @param {string[]} [options.value]
 * @returns {{ node: HTMLElement, read: () => string[], add: (path: string) => void }} `read()` drops empty rows and
 *   keeps the order
 */
export function rootsEditor({ place = null, browse = null, on = "host", value = [] }) {
  const menu = folderMenu({ place: { browse } });
  const browsable = Boolean(place) && menu.canBrowse;
  const editor = pathListEditor({
    value,
    itemLabel: t("Folder"),
    placeholder: "/path/to/folder",
    addLabel: t("+ Add folder"),
    emptyText: t("No folders yet. Sessions here can use only the default folder."),
    browse: browsable,
    pickerOptions: {
      title: machineFolderTitle(on),
      browseWhere: machineBrowsePhrase(on),
      ...(browsable ? {
        loader: placeFolderLoader(place), createFolder: (path) => api.createPlaceFolder(place, path),
        recover: { label: t("Show the place's folders"), path: "" },
      } : {}),
    },
  });
  const note = !browsable && menu.note ? el("p", { class: "hint" }, menu.note) : null;
  return { node: el("div", { class: "stack place-workspaces" }, editor.node, note), read: editor.read, add: editor.add };
}
