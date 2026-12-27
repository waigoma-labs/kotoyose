// The files a reply shows: `![…](file:…)` as an image in place, and a file link alone on its line as a card with a
// Download button. markdown.js finds them; this module builds their nodes.
//
// The text of a running reply is drawn again on every update. Each image and card is therefore built once per reply and
// handed out again on the next draw, so an image neither flickers nor loads twice.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { icon } from "../../components/icons.js";
import { openImageLightbox } from "../../components/image-lightbox.js";
import { languageForPath } from "../../components/syntax-highlight.js";
import { downloadFile } from "./file-download.js";
import { NO_PLACE_TEXT, fileName } from "./file-panel-model.js";

/**
 * @param {{ place: () => string|null, onFileLink: Function, download?: Function, imageProblem?: Function }} options
 *   `place` names the place the reply's files are read from; `onFileLink(ref, event)` opens the File panel.
 *   `download(place, path)` and `imageProblem(place, path)` (rejects with the server's reason) are replaced only by tests.
 */
export function createReplyFiles({
  place, onFileLink, download = downloadFile, imageProblem = (at, path) => api.checkPlaceFileImage(at, path),
}) {
  const built = new Map();
  let seen = new Map();

  /** The node for the n-th use of `key` in this draw, built on its first appearance. */
  function reuse(key, build) {
    const count = (seen.get(key) ?? 0) + 1;
    seen.set(key, count);
    const id = `${count}\0${key}`;
    if (!built.has(id)) built.set(id, build());
    return built.get(id);
  }

  function downloadButton(ref, note) {
    const button = el("button", {
      type: "button", class: "btn btn-icon chat-reply-download", title: t("Download"), "aria-label": t`Download ${fileName(ref.path)}`,
      onclick: async () => {
        button.disabled = true;
        note.hidden = true;
        try {
          const at = place();
          if (!at) throw new Error(NO_PLACE_TEXT);
          await download(at, ref.path);
        } catch (error) {
          note.textContent = error?.message || t("Could not download the file.");
          note.hidden = false;
        }
        button.disabled = false;
      },
    }, icon("download", { size: 16 }));
    return button;
  }

  // Everything is a span or a button: the nodes sit inside a paragraph.
  const errorNote = () => el("span", { class: "error chat-reply-file-error", role: "alert", hidden: true });

  function buildCard(ref, name) {
    const note = errorNote();
    return el("span", { class: "chat-reply-file" },
      el("span", { class: "chat-reply-file-row" },
        el("button", { type: "button", class: "chat-reply-file-open", title: ref.path, onclick: (event) => onFileLink(ref, event) },
          icon("file", { size: 16 }), el("span", { class: "chat-reply-file-name" }, name)),
        downloadButton(ref, note)),
      note);
  }

  function buildImage(ref, alt) {
    const name = alt || fileName(ref.path);
    const box = el("span", { class: "chat-reply-image" });
    const fail = (reason) => {
      const card = buildCard(ref, name);
      card.append(el("span", { class: "hint chat-reply-file-error" }, reason));
      box.replaceChildren(card);
    };
    const at = place();
    if (!at) {
      fail(NO_PLACE_TEXT);
      return box;
    }
    const src = api.placeFileImageUrl(at, ref.path);
    const image = el("img", { class: "chat-reply-image-img", src, alt: name, loading: "lazy" });
    image.addEventListener("error", async () => {
      let reason = t("Could not show this image.");
      try {
        await imageProblem(at, ref.path);
      } catch (error) {
        reason = error?.message || reason;
      }
      fail(reason);
    });
    const note = errorNote();
    box.append(
      el("button", { type: "button", class: "chat-reply-image-open", "aria-label": t`Open ${name}`, onclick: () => openImageLightbox(src, name) }, image),
      downloadButton(ref, note), note);
    return box;
  }

  return {
    /** Call before each draw of the reply's text. */
    begin() { seen = new Map(); },
    /** An image outside the reply's text (a tool row), which keeps its own node. */
    standaloneImage: (path) => buildImage({ path }, ""),
    image: (ref, alt) => reuse(`image\0${ref.path}\0${alt}`, () => buildImage(ref, alt)),
    /**
     * The card of a link that is alone on its line, or null to leave it a plain link: a list of source files is
     * usually a list of places in the code, not of files to save.
     */
    card(ref, label, { inList = false } = {}) {
      if (ref.line || (inList && languageForPath(ref.path))) return null;
      const name = label.replace(/[`*]/g, "").trim() || fileName(ref.path);
      return reuse(`card\0${ref.path}\0${name}`, () => buildCard(ref, name));
    },
  };
}
