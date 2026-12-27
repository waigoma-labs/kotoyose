// User message view: small image thumbnails above the bubble (click opens the lightbox), then the bubble with
// chips for attached files and the text.
// `parts` comes from message-attachments.js `userMessageParts` (pure).

import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { openImageLightbox } from "../../components/image-lightbox.js";

function thumbnail(image) {
  return el("button", {
    type: "button",
    class: "chat-msg-thumb",
    "aria-label": t`View ${image.name}`,
    onclick: () => openImageLightbox(image.dataUrl, image.name),
  }, el("img", { class: "chat-msg-thumb-img", src: image.dataUrl, alt: image.name, loading: "lazy" }));
}

/** @param {{ text: string, images: {name: string, dataUrl: string}[], files: string[] }} parts */
export function buildUserMessage({ text, images = [], files = [] }, { fallbackText = null } = {}) {
  const shownText = text || (images.length || files.length ? "" : fallbackText);
  return el("article", { class: "chat-msg chat-msg--user" },
    images.length ? el("div", { class: "chat-msg-thumbs" }, images.map(thumbnail)) : null,
    el("div", { class: "chat-msg-bubble" },
      files.length ? el("div", { class: "chips chat-msg-attachments" }, files.map((name) => el("span", { class: "chip" }, name))) : null,
      shownText ? el("div", { class: "chat-msg-text" }, shownText) : null));
}
