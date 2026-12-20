// サイドバーのプロジェクトグループをポインタ (マウス・タッチ・ペン) でドラッグして並べ替える。
// DOM 非依存の計算は projects-model.js (dropSlot など)。ここはポインタと DOM の扱いだけを持つ。
//
// 契約: ドラッグできるグループは `data-project-group="<名前>"` と `data-drag-section="<セクション>"` を持ち、
// その直下の `.chat-project-head` がハンドル (`.chat-project-tools` の中は除く)。再描画で DOM が差し替わるので、
// リスナーは一覧 (list) に 1 つだけ付け、ドラッグ中はグループ要素を毎回引き直す。
import { dropSlot, edgeScrollDelta, reorderNames, slotToIndex, withinSection } from "./projects-model.js";

export const MOUSE_DRAG_DISTANCE = 4;
export const TOUCH_PRESS_MS = 350;
// 長押しの間にこれ以上指が動いたら、スクロールの意図とみてドラッグを始めない。
const TOUCH_SLOP = 8;

const hasClass = (node, name) => String(node?.className ?? "").split(" ").includes(name);

function ancestor(node, test, stop) {
  for (let at = node; at && at !== stop; at = at.parentElement) if (test(at)) return at;
  return null;
}

/**
 * @param {HTMLElement} list スクロールする一覧 (リスナーの付け先)
 * @param {{ canStart?: () => boolean, onReorder: (section: string, names: string[]) => void, onEnd?: () => void }} options
 * @returns {{ active: () => boolean, cancel: () => void, destroy: () => void }}
 */
export function createProjectDrag(list, { canStart = () => true, onReorder, onEnd = () => {} }) {
  let press = null; // ボタンを押したが、まだドラッグが始まっていない
  let drag = null; // { section, name, pointerId, y, scroller }
  let guard = null; // 取り消し・ドロップの後に握りつぶす pointerup / click の後始末

  const groupsOf = (section) => Array.from(list.querySelectorAll("section"))
    .filter((node) => node.getAttribute("data-drag-section") === section);
  const rectsOf = (groups) => groups.map((node) => {
    const { top, bottom } = node.getBoundingClientRect();
    return { top, bottom };
  });

  function clearIndicator() {
    for (const node of list.querySelectorAll("section")) node.removeAttribute("data-drop");
  }

  function target() {
    const groups = groupsOf(drag.section);
    const from = groups.findIndex((node) => node.getAttribute("data-project-group") === drag.name);
    if (from < 0) return null;
    const rects = rectsOf(groups);
    if (!withinSection(rects, drag.y)) return { groups, from, slot: null };
    return { groups, from, slot: dropSlot(rects, drag.y) };
  }

  function showIndicator() {
    clearIndicator();
    const found = target();
    if (!found || found.slot === null) return;
    const { groups, from, slot } = found;
    if (slot === from || slot === from + 1) return;
    if (slot < groups.length) groups[slot].setAttribute("data-drop", "before");
    else groups[groups.length - 1].setAttribute("data-drop", "after");
  }

  function scrollStep() {
    if (!drag) return;
    drag.scroller = null;
    const delta = edgeScrollDelta(drag.y, list.getBoundingClientRect());
    if (!delta) return;
    const before = list.scrollTop;
    list.scrollTop += delta;
    if (list.scrollTop !== before) showIndicator();
    // 端に張り付いている間は動かし続ける (ポインタが止まっていても pointermove は来ない)。
    drag.scroller = globalThis.requestAnimationFrame?.(scrollStep) ?? null;
  }

  const stop = (event) => { if (drag || press?.timer) event.preventDefault?.(); };
  // 長押しの途中や、ドラッグ中に選択範囲やコンテキストメニューが立ち上がらないようにする。
  const blockers = ["selectstart", "contextmenu"];
  // タッチのスクロールを止められるかは touchstart の時点で決まるので、non-passive な touchmove は
  // ここ (マウント時) から一覧に付けておき、ドラッグ中だけ preventDefault する。
  const blockTouchScroll = (event) => { if (drag && event.cancelable !== false) event.preventDefault?.(); };
  const onBlur = () => { if (drag) cancel(); else if (press) { endPress(); unlisten(); } };

  function listen() {
    document.addEventListener("pointermove", onMove);
    document.addEventListener("pointerup", onUp);
    document.addEventListener("pointercancel", onCancel);
    document.addEventListener("keydown", onKey, true);
    globalThis.window?.addEventListener?.("blur", onBlur);
    for (const name of blockers) document.addEventListener(name, stop, true);
  }

  function unlisten() {
    document.removeEventListener("pointermove", onMove);
    document.removeEventListener("pointerup", onUp);
    document.removeEventListener("pointercancel", onCancel);
    document.removeEventListener("keydown", onKey, true);
    globalThis.window?.removeEventListener?.("blur", onBlur);
    for (const name of blockers) document.removeEventListener(name, stop, true);
  }

  function endPress() {
    if (press?.timer) clearTimeout(press.timer);
    press = null;
  }

  function begin() {
    const { section, name, pointerId, y } = press;
    endPress();
    // 長押しの間に再描画されていると押した時のグループ要素は外れているので、名前で引き直す。
    const group = groupsOf(section).find((node) => node.getAttribute("data-project-group") === name);
    if (!group) {
      unlisten();
      return;
    }
    drag = { section, name, pointerId, y, scroller: null };
    group.setAttribute("data-dragging", "");
    list.setAttribute("data-project-dragging", "");
    showIndicator();
    scrollStep();
  }

  /** ドラッグを畳む (直後のクリックの握りつぶしは arm)。 */
  function finish() {
    if (!drag) return;
    if (drag.scroller !== null) globalThis.cancelAnimationFrame?.(drag.scroller);
    for (const node of list.querySelectorAll("section")) node.removeAttribute("data-dragging");
    clearIndicator();
    list.removeAttribute("data-project-dragging");
    drag = null;
    onEnd();
  }

  function disarm() {
    if (!guard) return;
    for (const [name, handler] of guard) document.removeEventListener(name, handler, true);
    guard = null;
  }

  /**
   * ドラッグの後に来る click (トグル・リンク) を握りつぶす。ボタンが押されたままなら、その pointerup も。
   * 次の pointerdown までに click が来なければ (範囲外で離した等) 解除する。
   */
  function arm(pointerId, stillDown) {
    disarm();
    const swallow = (event) => {
      event.preventDefault?.();
      event.stopPropagation?.();
    };
    const listeners = [];
    const once = (name, handler) => { listeners.push([name, handler]); document.addEventListener(name, handler, true); };
    once("click", (event) => { swallow(event); disarm(); });
    once("pointerdown", () => disarm());
    if (stillDown) {
      once("pointerup", (event) => {
        if (event.pointerId !== pointerId) return;
        swallow(event);
        document.removeEventListener("pointerup", listeners.find(([name]) => name === "pointerup")[1], true);
      });
    }
    guard = listeners;
  }

  function drop() {
    const found = target();
    const { section } = drag;
    const name = drag.name;
    arm(drag.pointerId, false);
    finish();
    if (!found || found.slot === null) return;
    const names = found.groups.map((node) => node.getAttribute("data-project-group"));
    const next = reorderNames(names, found.from, slotToIndex(found.from, found.slot));
    if (next.some((item, index) => item !== names[index]) && canStart()) onReorder(section, next, name);
  }

  // pointerup を取りこぼした (ウィンドウ外で離した等) マウスは、次の move で buttons が 0 になっている。
  const lostMouseUp = (event) => event.pointerType === "mouse" && event.buttons === 0;

  function onMove(event) {
    if (press && event.pointerId === press.pointerId) {
      if (lostMouseUp(event)) {
        endPress();
        unlisten();
        return;
      }
      const moved = Math.hypot(event.clientX - press.x, event.clientY - press.y);
      if (press.touch) {
        if (moved > TOUCH_SLOP) {
          endPress();
          unlisten();
        }
      } else if (moved >= MOUSE_DRAG_DISTANCE) {
        press.y = event.clientY;
        begin();
      }
      return;
    }
    if (!drag || event.pointerId !== drag.pointerId) return;
    if (lostMouseUp(event)) {
      cancel(false);
      return;
    }
    drag.y = event.clientY;
    event.preventDefault?.();
    showIndicator();
    if (drag.scroller === null) scrollStep();
  }

  function onUp(event) {
    if (press && event.pointerId === press.pointerId) {
      endPress();
      unlisten();
      return;
    }
    if (!drag || event.pointerId !== drag.pointerId) return;
    drag.y = event.clientY ?? drag.y;
    unlisten();
    drop();
  }

  function onCancel(event) {
    if (press && event.pointerId === press.pointerId) {
      endPress();
      unlisten();
    } else if (drag && event.pointerId === drag.pointerId) {
      cancel(false);
    }
  }

  function onKey(event) {
    if (event.key !== "Escape" || !drag) return;
    event.preventDefault?.();
    event.stopPropagation?.();
    cancel(true);
  }

  /** ドラッグを取り消す。stillDown: 取り消した時点でまだボタンが押されている (Esc)。 */
  function cancel(stillDown = false) {
    endPress();
    unlisten();
    if (drag) arm(drag.pointerId, stillDown);
    finish();
  }

  function onDown(event) {
    if (press || drag || !canStart()) return;
    const touch = event.pointerType === "touch" || event.pointerType === "pen";
    if (!touch && event.button !== 0) return;
    const head = ancestor(event.target, (node) => hasClass(node, "chat-project-head"), list);
    if (!head || ancestor(event.target, (node) => hasClass(node, "chat-project-tools"), head)) return;
    const group = head.parentElement;
    const section = group?.getAttribute("data-drag-section");
    const name = group?.getAttribute("data-project-group");
    if (!section || !name) return;
    press = {
      group, section, name, touch, pointerId: event.pointerId, x: event.clientX, y: event.clientY, timer: null,
    };
    if (touch) press.timer = setTimeout(() => { if (press) begin(); }, TOUCH_PRESS_MS);
    listen();
  }

  list.addEventListener("pointerdown", onDown);
  list.addEventListener("touchmove", blockTouchScroll, { passive: false });
  return {
    active: () => drag !== null,
    cancel: () => cancel(false),
    destroy() {
      cancel(false);
      disarm();
      list.removeEventListener("pointerdown", onDown);
      list.removeEventListener("touchmove", blockTouchScroll, { passive: false });
    },
  };
}
