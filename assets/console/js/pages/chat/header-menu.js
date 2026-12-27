import { icon } from "../../components/icons.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";

export function mountHeaderMenu({ onRename, onDelete, extraItems = () => [], hasConversation = () => true }) {
  const trigger = el("button", {
    class: "chat-header-menu-trigger", type: "button", "aria-label": t("Conversation actions"), title: t("Conversation actions"),
    "aria-haspopup": "menu", "aria-expanded": "false",
  }, icon("more"));
  const menu = el("div", { class: "chat-header-menu-items", role: "menu", "aria-label": t("Conversation actions"), hidden: true });
  const node = el("div", { class: "chat-header-menu", "data-bare": "" }, trigger, menu);
  let moveHandler = null;

  function close(restoreFocus = false) {
    menu.hidden = true;
    trigger.setAttribute("aria-expanded", "false");
    document.removeEventListener("pointerdown", outside, true);
    if (restoreFocus) trigger.focus();
  }

  function outside(event) {
    if (!node.contains(event.target)) close();
  }

  function item(label, action) {
    return el("button", {
      type: "button", role: "menuitem", tabindex: "-1", class: "chat-selection-option",
      onclick: () => {
        if (!action) return;
        close(true);
        return action();
      },
    }, label);
  }

  // Rename, Move and Delete need a conversation; without one the menu holds only the extra items.
  function build() {
    const extras = extraItems().map(({ label, action }) => item(label, action));
    if (!hasConversation()) return extras;
    const move = item(t("Move to project"), moveHandler);
    if (!moveHandler) {
      move.setAttribute("aria-disabled", "true");
      move.setAttribute("title", t("Project moves are unavailable"));
    }
    return [...extras, item(t("Rename"), onRename), move, item(t("Delete"), onDelete)];
  }

  /** Rebuilds the items of an open menu (an extra item's text can change under it), keeping the focused position. */
  function refresh() {
    if (menu.hidden) return;
    const index = Array.from(menu.querySelectorAll("button")).indexOf(document.activeElement);
    menu.replaceChildren(...build());
    if (index >= 0) Array.from(menu.querySelectorAll("button")).at(index)?.focus();
  }

  /** A dim dot on the closed trigger with its meaning in the accessible name; null clears it. */
  function setCue(text) {
    const label = text ? t`Conversation actions (${text})` : t("Conversation actions");
    trigger.setAttribute("aria-label", label);
    trigger.setAttribute("title", label);
    if (text) trigger.setAttribute("data-attention", "");
    else trigger.removeAttribute("data-attention");
  }

  function open(index) {
    menu.replaceChildren(...build());
    menu.hidden = false;
    // Keep the menu inside the stage: the focus view anchors it at the trigger's left, so flip when it would overflow.
    menu.removeAttribute("data-align");
    const stage = node.closest?.(".chat-stage")?.getBoundingClientRect?.();
    const box = menu.getBoundingClientRect?.();
    if (stage && box && box.right > stage.right - 8) menu.setAttribute("data-align", "end");
    trigger.setAttribute("aria-expanded", "true");
    document.addEventListener("pointerdown", outside, true);
    Array.from(menu.querySelectorAll("button")).at(index).focus();
  }

  trigger.addEventListener("click", () => menu.hidden ? open(0) : close(true));
  trigger.addEventListener("keydown", (event) => {
    if (!["ArrowDown", "ArrowUp"].includes(event.key)) return;
    event.preventDefault();
    open(event.key === "ArrowDown" ? 0 : -1);
  });

  menu.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close(true);
      return;
    }
    if (event.key === "Tab") {
      close(true);
      return;
    }
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    const items = Array.from(menu.querySelectorAll("button"));
    const index = items.indexOf(document.activeElement);
    const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
      : (index + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
    items[next].focus();
  });
  node.addEventListener("focusout", (event) => {
    if (event.relatedTarget && !node.contains(event.relatedTarget)) close();
  });

  return {
    node, close, refresh, setCue, trigger,
    setBusy(busy) { trigger.disabled = busy; },
    registerMoveHandler(handler) {
      close();
      moveHandler = handler;
    },
  };
}
