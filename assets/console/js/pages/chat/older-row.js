// The row at the top of the loaded turns: "Load older turns", its loading line, and its failure with Retry.
// It loads by itself when it scrolls into view (IntersectionObserver) and by its button.

import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { errorState, loadingState } from "../../components/states.js";
import { createRootedObserver } from "./rooted-observer.js";

/** What the row shows: the loader's `status`. */
export const OLDER_STATUS = Object.freeze({ IDLE: "idle", LOADING: "loading", FAILED: "failed" });

/** `getRoot()`: the element that scrolls (the list), or null when the page scrolls (the viewport is the root then). */
export function createOlderRow({ onLoad, getRoot = () => null }) {
  let status = OLDER_STATUS.IDLE;
  // Focusable by script so the keyboard's place can stay on the row while its button gives way to the loading line.
  const node = el("div", { class: "chat-older-row", tabindex: "-1" });

  const loadButton = (label) => el("button", {
    type: "button", class: "btn btn-sm btn-quiet chat-older-load", onclick: () => onLoad(),
  }, label);

  // The margin starts the read a little before the top edge arrives. Failure waits for the button: no retry loop.
  const observer = createRootedObserver({
    getRoot, rootMargin: "240px 0px 0px 0px",
    onIntersect: () => { if (status === OLDER_STATUS.IDLE) onLoad(); },
  });

  return {
    node,
    sync({ status: next, error = null }) {
      const hadFocus = node.contains(globalThis.document?.activeElement);
      status = next;
      if (status === OLDER_STATUS.LOADING) {
        node.replaceChildren(loadingState(t("Loading older turns…")));
      } else if (status === OLDER_STATUS.FAILED) {
        node.replaceChildren(errorState(t`Could not load older turns: ${error ?? t("unknown error")}`, loadButton(t("Retry"))));
      } else {
        node.replaceChildren(loadButton(t("Load older turns")));
      }
      node.setAttribute("data-state", status);
      if (hadFocus) (node.querySelector("button") ?? node).focus({ preventScroll: true });
    },
    /** Watch the row (again): an observer reports only changes, so a row that is still in view after a read needs this. */
    watch() { observer.observe(node); },
    unwatch() { observer.unobserve(node); },
    /** The window changed size: the scroller may be another one now. */
    reselect() { observer.reselect(); },
    dispose() { observer.disconnect(); },
  };
}
