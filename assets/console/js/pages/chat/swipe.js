// Swiping the Chat screen of a phone opens and closes its two drawers: the chat list (left) and the side pane (right).
// The listeners are passive and never stop the browser's own scrolling; only a clearly sideways stroke counts.

// Distances in CSS px, `flickSpeed` in px per ms.
export const SWIPE = Object.freeze({
  edge: 24, slop: 10, distance: 70, flickDistance: 30, flickSpeed: 0.5, ratio: 1.7, holdMs: 400,
});

// Where a sideways stroke means something else: text fields and controls that are dragged.
const OWN_GESTURE = "input, textarea, select, [contenteditable]:not([contenteditable=\"false\"]), [role=\"slider\"], [role=\"separator\"]";
const OVERLAYS = "dialog[open], [role=\"dialog\"], [role=\"alertdialog\"], [role=\"menu\"], .search-menu, details.chat-project-menu[open]";

/** Whether a stroke may start here. `x` is where the finger went down, `width` the window's. */
export function swipeStartAllowed({ x, width, ownGesture = false, selecting = false, overlay = false, zoomed = false }) {
  // The screen's own edges belong to the system's Back gesture.
  return x >= SWIPE.edge && x <= width - SWIPE.edge && !ownGesture && !selecting && !overlay && !zoomed;
}

/** What the finger's first real movement is: null while too small to tell, "x" (sideways) or "other". */
export function swipeAxis({ dx, dy, ms }) {
  if (Math.max(Math.abs(dx), Math.abs(dy)) < SWIPE.slop) return null;
  // Held still first: a text selection, a context menu or a drag.
  if (ms > SWIPE.holdMs) return "other";
  return Math.abs(dx) > Math.abs(dy) ? "x" : "other";
}

/** "left", "right" or null for a whole stroke: far or fast enough, and much more sideways than up or down. */
export function swipeDirection({ dx, dy, ms }) {
  const across = Math.abs(dx);
  if (across < Math.abs(dy) * SWIPE.ratio) return null;
  const flick = across >= SWIPE.flickDistance && across / Math.max(ms, 1) >= SWIPE.flickSpeed;
  if (across < SWIPE.distance && !flick) return null;
  return dx < 0 ? "left" : "right";
}

/**
 * The stroke directions already taken by sideways scrollers under the finger (`boxes`, as they are when it goes down):
 * a finger moving left scrolls towards the end, one moving right towards the start.
 */
export function scrollTaken(boxes) {
  return {
    left: boxes.some(({ scrollLeft, scrollWidth, clientWidth }) => scrollLeft + clientWidth < scrollWidth - 1),
    right: boxes.some(({ scrollLeft }) => scrollLeft > 0),
  };
}

/** What a stroke does: it closes the drawer in front, or with none open brings in the one on the other side. */
export function swipeAction(direction, { listOpen, paneOpen }) {
  if (direction === "left") return listOpen ? "close-list" : paneOpen ? null : "open-pane";
  if (direction === "right") return paneOpen ? "close-pane" : listOpen ? null : "open-list";
  return null;
}

function sidewaysScrollers(target) {
  const boxes = [];
  for (let node = target; node; node = node.parentElement) {
    if (!(node.scrollWidth > node.clientWidth)) continue;
    const overflow = globalThis.getComputedStyle?.(node)?.overflowX;
    if (overflow === "auto" || overflow === "scroll") boxes.push(node);
  }
  return boxes;
}

/** A dialog or menu on screen. The side pane is a dialog itself while it is a drawer, and is not counted. */
function overlayOpen() {
  return Array.from(document.querySelectorAll(OVERLAYS))
    .some((node) => !node.classList.contains("chat-side-pane") && node.getClientRects().length > 0);
}

const selecting = () => Boolean(globalThis.getSelection?.()?.toString());

/**
 * Listens on `root`. `enabled()` says whether this screen swipes now, `state()` returns `{ listOpen, paneOpen }`, and
 * `actions` has a function for each of `swipeAction`'s answers. Returns the function that stops listening on the window.
 */
export function mountSwipe(root, { enabled, state, actions }) {
  let stroke = null;
  // Menus and popups close on a pointerdown outside them, before touchstart: look before they do.
  let covered = false;
  const look = (event) => {
    if (event.pointerType === "touch" && event.isPrimary) covered = overlayOpen();
  };
  const travel = (touch, event) => ({ dx: touch.clientX - stroke.x, dy: touch.clientY - stroke.y, ms: event.timeStamp - stroke.at });

  function start(event) {
    stroke = null;
    if (event.touches.length !== 1 || !enabled()) return;
    const { clientX: x, clientY: y } = event.touches[0];
    const allowed = swipeStartAllowed({
      x, width: globalThis.innerWidth, ownGesture: Boolean(event.target.closest?.(OWN_GESTURE)), selecting: selecting(),
      overlay: covered || overlayOpen(), zoomed: (globalThis.visualViewport?.scale ?? 1) > 1.01,
    });
    if (allowed) stroke = { x, y, at: event.timeStamp, axis: null, taken: scrollTaken(sidewaysScrollers(event.target)) };
  }

  function move(event) {
    if (!stroke || stroke.axis) return;
    const axis = swipeAxis(travel(event.touches[0], event));
    if (axis === "other") stroke = null;
    else stroke.axis = axis;
  }

  function end(event) {
    if (!stroke) return;
    const direction = swipeDirection(travel(event.changedTouches[0], event));
    const { taken } = stroke;
    stroke = null;
    if (!direction || taken[direction] || selecting() || overlayOpen()) return;
    const action = swipeAction(direction, state());
    if (action) actions[action]();
  }

  root.addEventListener("touchstart", start, { passive: true });
  root.addEventListener("touchmove", move, { passive: true });
  root.addEventListener("touchend", end, { passive: true });
  root.addEventListener("touchcancel", () => { stroke = null; }, { passive: true });
  globalThis.window?.addEventListener?.("pointerdown", look, true);
  return () => globalThis.window?.removeEventListener?.("pointerdown", look, true);
}
