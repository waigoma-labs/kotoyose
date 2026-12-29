// Image overlay: opens over the page, zooms (image-zoom.js), closes on Esc, a click outside the image or the x button.

import { el } from "../core/dom.js";
import { t } from "../core/i18n.js";
import { icon } from "./icons.js";
import { mountImageZoom } from "./image-zoom.js";

let openLightbox = null;

/** Close the open lightbox, if any. */
export function closeImageLightbox() {
  openLightbox?.close();
}

/**
 * Show `src` full size. Only one lightbox exists at a time; focus returns to the element that opened it.
 * @param {string} src image URL (a data URL for chat uploads)
 * @param {string} [alt] accessible name of the image
 */
export function openImageLightbox(src, alt = t("Image")) {
  closeImageLightbox();
  const opener = document.activeElement;
  const image = el("img", { class: "image-lightbox-img", src, alt });
  const closeButton = el("button", { type: "button", class: "image-lightbox-close", title: t("Close"), "aria-label": t("Close image") }, icon("close", { size: 20 }));
  const overlay = el("div", { class: "image-lightbox", role: "dialog", "aria-modal": "true", "aria-label": alt }, image, closeButton);
  const zoom = mountImageZoom(overlay, image);

  const onKey = (event) => {
    if (event.key === "Tab") {
      // 閉じるボタンだけがフォーカス可能なので、Tab はそこに留める。
      event.preventDefault?.();
      closeButton.focus();
      return;
    }
    if (zoom.onKey(event)) {
      event.preventDefault?.();
      return;
    }
    if (event.key !== "Escape") return;
    event.stopPropagation?.();
    close();
  };
  function close() {
    if (openLightbox?.overlay !== overlay) return;
    openLightbox = null;
    document.removeEventListener("keydown", onKey, true);
    overlay.remove();
    opener?.focus?.();
  }

  // A click on the backdrop closes; a click on the image itself zooms, and the end of a drag is neither.
  overlay.addEventListener("click", (event) => {
    if (event.target === overlay && !zoom.wasDrag()) close();
  });
  closeButton.addEventListener("click", close);
  document.addEventListener("keydown", onKey, true);
  document.body.append(overlay);
  closeButton.focus();
  openLightbox = { overlay, close };
  return close;
}
