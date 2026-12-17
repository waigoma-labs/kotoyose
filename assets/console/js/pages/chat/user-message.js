// User message view: the text, attached image thumbnails (click opens the lightbox) and chips for attached files.
// `parts` comes from message-attachments.js `userMessageParts` (pure).

import { el } from "../../core/dom.js";
import { openImageLightbox } from "../../components/image-lightbox.js";

function thumbnail(image) {
  return el("button", {
    type: "button",
    class: "chat-msg-thumb",
    "aria-label": `View ${image.name}`,
    onclick: () => openImageLightbox(image.dataUrl, image.name),
  }, el("img", { class: "chat-msg-thumb-img", src: image.dataUrl, alt: image.name, loading: "lazy" }));
}

/** @param {{ text: string, images: {name: string, dataUrl: string}[], files: string[] }} parts */
export function buildUserMessage({ text, images = [], files = [] }, { fallbackText = null } = {}) {
  const shownText = text || (images.length || files.length ? "" : fallbackText);
  return el("article", { class: "chat-msg chat-msg--user" },
    el("div", { class: "chat-msg-bubble" },
      images.length ? el("div", { class: "chat-msg-thumbs" }, images.map(thumbnail)) : null,
      files.length ? el("div", { class: "chips chat-msg-attachments" }, files.map((name) => el("span", { class: "chip" }, name))) : null,
      shownText ? el("div", { class: "chat-msg-text" }, shownText) : null));
}
