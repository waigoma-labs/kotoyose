// Saving one file of a place through the browser, shared by the File panel and the files shown in a reply.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";

/** Hands the download to the browser; the server's `attachment` answer keeps the page where it is. */
export function saveFile(place, path) {
  const link = el("a", { href: api.placeFileDownloadUrl(place, path), download: "" });
  document.body.append(link);
  link.click();
  link.remove();
}

/** Asks the server first, so a refusal throws its reason instead of being saved as if it were the file. */
export async function downloadFile(place, path) {
  await api.checkPlaceFileDownload(place, path);
  saveFile(place, path);
}
