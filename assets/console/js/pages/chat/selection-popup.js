// 選択チップのポップオーバー本体: 位置合わせ (狭い画面では下からのシート)・行の横パネル・閉じ方とキー操作。
// 何を並べて、選んだときに何をするかは知らない。composer と サイドチャットが同じ振る舞いになるように共有する。
import { t } from "../../core/i18n.js";
import { menuItems, moveByArrow } from "./selection-menu.js";
import { el } from "../../core/dom.js";
import { openingFocus } from "../../core/touch.js";

const HOVER_INTENT_MS = 120;
/** Module wide: two popup owners on one page must not give their side panels the same id. */
let sideIds = 0;

/**
 * The popups of one owner: at most one is open at a time.
 * @param {{ onToggle?: (open: boolean) => void, bounds?: () => Element|null }} [options] `onToggle` hears when a popup
 *   opens and closes; `bounds` gives the element the popup stays inside (none: the window)
 */
export function selectionPopups({ onToggle = () => {}, bounds = () => null } = {}) {
  let active = null;

  function isSheet(panel) {
    return globalThis.getComputedStyle?.(panel)?.getPropertyValue("--chat-popup-sheet").trim() === "1";
  }

  function onPageScroll() {
    // The chip may already be off screen: return focus without scrolling the page back to it.
    if (active && !isSheet(active.panel)) dismiss()?.focus({ preventScroll: true });
  }

  function onResize() {
    if (!active) return;
    positionPopup();
    // A side panel may move the popup left again to keep its room on the right.
    active.syncSide();
  }

  function positionPopup() {
    const { panel, slot } = active;
    // CSS owns the mobile breakpoint and switches the popup to a fixed bottom sheet.
    if (isSheet(panel)) {
      panel.style.removeProperty("left");
      return;
    }
    const anchor = slot.getBoundingClientRect?.();
    if (!anchor) return;
    const stage = bounds()?.getBoundingClientRect() ?? { left: 0, right: innerWidth, top: 0, bottom: innerHeight };
    const viewport = document.documentElement;
    const leftBound = Math.max(0, stage.left) + 8;
    const rightBound = Math.min(viewport.clientWidth, stage.right) - 8;
    const above = anchor.top - Math.max(0, stage.top) - 8;
    const below = Math.min(viewport.clientHeight, stage.bottom) - anchor.bottom - 8;
    panel.style.setProperty("--chat-popup-width", `${Math.max(0, rightBound - leftBound)}px`);
    panel.style.maxHeight = "";
    const { width, height } = panel.getBoundingClientRect();
    const openBelow = (active.placement === "roomiest" || height > above) && below > above;
    const availableHeight = openBelow ? below : above;
    panel.style.maxHeight = `min(var(--chat-popup-max), ${Math.max(0, availableHeight)}px)`;
    panel.style.top = openBelow ? `${anchor.bottom + 8}px` : "auto";
    panel.style.bottom = openBelow ? "auto" : `${viewport.clientHeight - anchor.top + 8}px`;
    const preferredLeft = anchor.left + width > rightBound ? anchor.right - width : anchor.left;
    panel.style.left = `${Math.max(leftBound, Math.min(preferredLeft, rightBound - width))}px`;
  }

  function onOutsidePointer(event) {
    if (!active.slot.contains(event.target)) dismiss();
  }

  function dismiss() {
    if (!active) return null;
    const { chip, panel } = active;
    active.closeSide();
    active = null;
    document.removeEventListener("pointerdown", onOutsidePointer, true);
    globalThis.removeEventListener?.("resize", onResize);
    globalThis.removeEventListener?.("scroll", onPageScroll);
    panel.remove();
    chip.setAttribute("aria-expanded", "false");
    onToggle(false);
    return chip;
  }

  function close() {
    dismiss()?.focus();
  }

  /**
   * The popup's optional side panel: on the popup's right on wide screens (the popup moves left when the window has
   * no room there, as Cursor's do), or in place of its list (with a Back button) in the bottom sheet. Rows opt in with `attachSide`; → opens it, ← and Escape close it.
   * Once open beside the popup it follows the pointer: another row with a panel switches it, a row without one
   * closes it, and leaving popup and panel closes it shortly after unless focus is inside the panel.
   */
  function sidePanels(panel, main) {
    // Rows are rebuilt as the search changes; openers of dropped rows go with them.
    const openers = new WeakMap();
    const previews = new WeakMap();
    let side = null;
    let leaveTimer = null;
    let intentTimer = null;
    const cancelLeave = () => {
      clearTimeout(leaveTimer);
      leaveTimer = null;
    };
    const cancelIntent = () => {
      clearTimeout(intentTimer);
      intentTimer = null;
    };

    function place() {
      if (!side || panel.getAttribute("data-drilled") != null) return;
      let box = panel.getBoundingClientRect?.();
      const anchor = side.row.node.getBoundingClientRect?.();
      if (!box || !anchor) return;
      const viewport = document.documentElement;
      const [minX, maxX, minY] = [8, viewport.clientWidth - 8, 8];
      // The panel never reaches below the popup, so it leaves the composer (and Send / Stop) uncovered.
      const maxY = Math.min(viewport.clientHeight - 8, box.bottom);
      const node = side.node;
      node.style.maxHeight = `${Math.max(0, Math.min(420, maxY - minY))}px`;
      const { width, height } = node.getBoundingClientRect();
      // Always on the right: a popup too close to the window's edge moves left to make room (and stays there).
      const shift = Math.min(box.right + 4 + width - maxX, box.left - minX);
      if (shift > 0) {
        panel.style.left = `${box.left - shift}px`;
        box = { left: box.left - shift, right: box.right - shift };
      }
      node.style.left = `${Math.max(minX, Math.min(box.right + 4, maxX - width))}px`;
      node.style.top = `${Math.max(minY, Math.min(anchor.top - 5, maxY - height))}px`;
    }

    function closeSide(returnFocus = false) {
      cancelLeave();
      cancelIntent();
      if (!side) return;
      const { node, row: owner, observer } = side;
      side = null;
      observer?.disconnect();
      node.remove();
      panel.removeAttribute("data-drilled");
      owner.node.removeAttribute("data-open");
      owner.more.setAttribute("aria-expanded", "false");
      owner.option.setAttribute("aria-expanded", "false");
      owner.option.removeAttribute("aria-controls");
      if (returnFocus) owner.option.focus();
    }

    /** After a resize: a panel opened beside the popup cannot follow it into the bottom sheet (or back). */
    function syncSide() {
      if (!side) return;
      if (side.drill === isSheet(panel)) {
        place();
        return;
      }
      closeSide(side.node.contains(document.activeElement));
    }

    function openSide(owner, build, focus) {
      if (side?.row !== owner) {
        closeSide();
        const drill = isSheet(panel);
        const { label, content, initialFocus } = build();
        const node = el("div", {
          class: "chat-selection-side", id: `chat-selection-side-${++sideIds}`, role: "group", "aria-label": label, tabindex: "-1",
        },
          drill && el("div", { class: "chat-selection-back" },
            el("button", { type: "button", onclick: () => closeSide(true) }, t("‹ Back")),
            el("span", { "aria-hidden": "true" }, owner.option.children[0]?.textContent)),
          content);
        // Opening the folder browser grows the panel: keep it inside the window.
        const observer = typeof globalThis.ResizeObserver === "function" && !drill ? new globalThis.ResizeObserver(() => place()) : null;
        side = { node, row: owner, initialFocus, observer, drill };
        panel.append(node);
        observer?.observe(node);
        if (drill) panel.setAttribute("data-drilled", "");
        owner.node.setAttribute("data-open", "");
        owner.more.setAttribute("aria-expanded", "true");
        owner.option.setAttribute("aria-expanded", "true");
        owner.option.setAttribute("aria-controls", node.getAttribute("id"));
        place();
        if (drill) focus = true;
      }
      if (!focus) return;
      const first = side.initialFocus ? openingFocus(side.initialFocus, side.node)
        : menuItems(side.node).find((item) => item.getAttribute("aria-checked") === "true") ?? menuItems(side.node)[0] ?? side.node;
      first.focus();
    }

    function attachSide(owner, build, label) {
      const more = el("button", {
        type: "button", class: "chat-menu-more", tabindex: "-1", "aria-label": label, title: label, "aria-expanded": "false",
      }, "›");
      owner.option.setAttribute("aria-keyshortcuts", "ArrowRight");
      owner.option.setAttribute("aria-expanded", "false");
      const open = (focus) => openSide(owner, build, focus);
      more.addEventListener("click", () => open(true));
      // Hover and focus preview the panel beside the popup; the bottom sheet only drills in on a tap.
      more.addEventListener("pointerenter", () => { if (!isSheet(panel)) open(false); });
      more.addEventListener("focus", () => { if (!isSheet(panel)) open(false); });
      owner.more = more;
      owner.node.append(more);
      openers.set(owner.option, () => open(true));
      previews.set(owner.node, () => open(false));
      return () => open(true);
    }

    /** The menu row, toggle or footer link under the pointer, or null over a heading, the search or a gap. */
    function hoveredRow(target) {
      for (let node = target; node && node !== main; node = node.parentElement) {
        const names = String(node.className ?? "").split(" ");
        // A toggle rebuilds the rows, so a panel opened from one of them has to close first.
        if (["chat-menu-row", "chat-menu-footer", "chat-menu-fold", "chat-menu-older"].some((name) => names.includes(name))) return node;
      }
      return null;
    }

    // Resting on a row with a panel opens it after a short pause; once one is open, the pointer moves it at once.
    main.addEventListener("pointerover", (event) => {
      if (side?.drill || isSheet(panel)) return;
      const hovered = hoveredRow(event.target);
      if (hovered === side?.row.node) return;
      cancelIntent();
      const preview = hovered && previews.get(hovered);
      if (side) {
        if (!hovered) return;
        if (preview) preview();
        else closeSide();
      } else if (preview) {
        intentTimer = setTimeout(() => {
          intentTimer = null;
          if (panel.isConnected) preview();
        }, HOVER_INTENT_MS);
      }
    });
    panel.addEventListener("pointerenter", cancelLeave);
    panel.addEventListener("pointerleave", () => {
      cancelIntent();
      if (!side || side.drill) return;
      cancelLeave();
      leaveTimer = setTimeout(() => {
        leaveTimer = null;
        if (side && !side.node.contains(document.activeElement)) closeSide();
      }, 200);
    });

    // Typing in the list's search rebuilds its rows, so a panel opened from one of them closes.
    main.addEventListener("input", () => closeSide());
    panel.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation?.();
        if (side) closeSide(true);
        else close();
      }
    }, true);
    panel.addEventListener("keydown", (event) => {
      const inSide = Boolean(side?.node.contains(event.target));
      const typing = event.target?.tagName === "INPUT";
      if (event.key === "ArrowRight" && !typing && openers.has(event.target)) {
        event.preventDefault();
        openers.get(event.target)();
        return;
      }
      if (event.key === "ArrowLeft" && inSide && !typing) {
        event.preventDefault();
        closeSide(true);
        return;
      }
      moveByArrow(event, inSide ? side.node : main);
    });
    return { attachSide, closeSide, syncSide };
  }

  /**
   * @param {HTMLElement} chip
   * @param {HTMLElement} slot the chip's parent; the popup is added to it and a press outside it closes the popup
   * @param {{ name: string, label: string, build: (ui: object) => object }} spec `build` gets
   *   `{ attachSide, closeSide, close }` and returns `{ content, initialFocus?, placement?, reveal? }`
   */
  function toggle(chip, slot, { name, label, build }) {
    const wasOpen = active?.chip === chip;
    close();
    if (wasOpen) return;

    const main = el("div", { class: "chat-selection-main" });
    const panel = el("div", { class: `chat-selection-popup chat-selection-popup--${name}`, role: "dialog", "aria-label": label, tabindex: "-1" }, main);
    const { attachSide, closeSide, syncSide } = sidePanels(panel, main);
    const { initialFocus, placement, content, reveal } = build({ attachSide, closeSide, close });
    main.append(...[content].flat().filter(Boolean));
    panel.addEventListener("focusout", (event) => {
      if (active?.panel === panel && event.relatedTarget && !slot.contains(event.relatedTarget)) dismiss();
    });
    slot.append(panel);
    active = { placement, chip, panel, slot, closeSide, syncSide };
    positionPopup();
    reveal?.();
    document.addEventListener("pointerdown", onOutsidePointer, true);
    globalThis.addEventListener?.("resize", onResize);
    globalThis.addEventListener?.("scroll", onPageScroll);
    chip.setAttribute("aria-expanded", "true");
    onToggle(true);
    const enabled = menuItems(main);
    const first = initialFocus ? openingFocus(initialFocus, panel)
      : enabled.find((item) => item.getAttribute("aria-checked") === "true") ?? enabled[0] ?? panel;
    first.focus();
  }

  return {
    /** Makes `chip` open and close its popup; `spec` is asked on each opening. */
    bind(chip, slot, spec) {
      chip.addEventListener("click", () => toggle(chip, slot, spec()));
      chip.addEventListener("keydown", (event) => {
        if (event.key === "Escape" && active?.chip === chip) {
          event.preventDefault();
          close();
        }
      });
    },
    /** Closes and gives the focus back to the chip. */
    close,
    /** Closes and leaves the focus where it is; returns the chip of the popup that was open. */
    dismiss: () => (active ? dismiss() : null),
    /** After something next to the chip moved: the open popup follows. */
    reposition: onResize,
    openSlot: () => active?.slot ?? null,
  };
}
