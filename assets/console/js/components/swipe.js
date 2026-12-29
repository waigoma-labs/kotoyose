// Swiping a phone's screen opens and closes its drawers: the chat list or the menu (left) and the Chat's side pane (right).
// The listeners are passive and never stop the browser's own scrolling; only a clearly sideways stroke counts.
// Where drawers slide (drawer-motion.js) the drawer follows the finger; elsewhere the whole stroke is judged at its end.

// Distances in CSS px, `flickSpeed` in px per ms, `settle` a share of the drawer's width.
export const SWIPE = Object.freeze({
  edge: 24, slop: 10, distance: 70, flickDistance: 30, flickSpeed: 0.5, ratio: 1.7, holdMs: 400,
  settle: 0.4, speedMs: 100,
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
 * The finger's speed along x as it lifts, from `samples` of `{ x, at }` ending with the lift. Only the last moments
 * count, so a finger that stopped before lifting has none.
 */
export function releaseSpeed(samples) {
  const last = samples.at(-1);
  const first = samples.find(({ at }) => last.at - at <= SWIPE.speedMs);
  return last.at > first.at ? (last.x - first.x) / (last.at - first.at) : 0;
}

/**
 * Whether a dragged drawer goes through with its change (opens or closes) when let go, instead of sliding back.
 * `distance` and `speed` are positive towards the change; `width` is the drawer's.
 */
export function dragCommits({ distance, speed, width }) {
  if (speed <= -SWIPE.flickSpeed) return false;
  if (speed >= SWIPE.flickSpeed && distance >= SWIPE.flickDistance) return true;
  return distance >= width * SWIPE.settle;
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
 * Listens on `root`. `enabled()` says whether this screen swipes now, `state()` returns `{ listOpen, paneOpen }`,
 * `actions` has a function for each of `swipeAction`'s answers that has a drawer here, and `drag(action)` gives the drawer that action moves
 * to the finger (null: nothing follows it). Returns the function that stops listening on the window.
 */
export function mountSwipe(root, { enabled, state, actions, drag = () => null }) {
  let stroke = null;
  // Menus and popups close on a pointerdown outside them, before touchstart: look before they do.
  let covered = false;
  const look = (event) => {
    if (event.pointerType === "touch" && event.isPrimary) covered = overlayOpen();
  };
  const travel = (touch, event) => ({ dx: touch.clientX - stroke.x, dy: touch.clientY - stroke.y, ms: event.timeStamp - stroke.at });

  // On the touched node, not `root`: a node that a redraw removes mid-stroke keeps its events but they stop bubbling.
  function listen(target, method) {
    for (const [type, listener] of [["touchmove", move], ["touchend", end], ["touchcancel", drop]]) {
      target[method]?.(type, listener, { passive: true });
    }
  }

  function take() {
    const taken = stroke;
    stroke = null;
    if (taken) listen(taken.target, "removeEventListener");
    return taken;
  }

  /** Gives the stroke up; a drawer it was holding slides back. */
  function drop() {
    take()?.held?.drawer.release(null);
  }

  function start(event) {
    drop();
    if (event.touches.length !== 1 || !enabled()) return;
    const { clientX: x, clientY: y } = event.touches[0];
    const allowed = swipeStartAllowed({
      x, width: globalThis.innerWidth, ownGesture: Boolean(event.target.closest?.(OWN_GESTURE)), selecting: selecting(),
      overlay: covered || overlayOpen(), zoomed: (globalThis.visualViewport?.scale ?? 1) > 1.01,
    });
    if (!allowed) return;
    const { target } = event;
    stroke = { x, y, at: event.timeStamp, target, axis: null, held: null, taken: scrollTaken(sidewaysScrollers(target)) };
    listen(target, "addEventListener");
  }

  /** At the moment a stroke turns out to be sideways: takes hold of the drawer it would move. */
  function hold({ dx, dy }) {
    // A slanted stroke may still be the browser scrolling up or down: nothing follows that.
    if (Math.abs(dx) < Math.abs(dy) * SWIPE.ratio) return null;
    const direction = dx < 0 ? "left" : "right";
    const action = swipeAction(direction, state());
    if (!action || stroke.taken[direction] || selecting() || overlayOpen()) return null;
    const drawer = drag(action);
    return drawer && { drawer, action, direction, sign: dx < 0 ? -1 : 1, samples: [{ x: stroke.x, at: stroke.at }] };
  }

  function follow(touch, event) {
    const { drawer, action, sign, samples } = stroke.held;
    samples.push({ x: touch.clientX, at: event.timeStamp });
    const share = Math.min(1, Math.max(0, (touch.clientX - stroke.x) * sign / drawer.width));
    drawer.move(action.startsWith("open-") ? share : 1 - share);
  }

  function move(event) {
    if (!stroke) return;
    if (event.touches.length !== 1) return drop();
    const touch = event.touches[0];
    if (!stroke.axis) {
      const moved = travel(touch, event);
      const axis = swipeAxis(moved);
      if (axis === "other") return drop();
      if (!axis) return;
      stroke.axis = axis;
      stroke.held = hold(moved);
    }
    if (stroke.held) follow(touch, event);
  }

  function end(event) {
    if (!stroke) return;
    const touch = event.changedTouches[0];
    const moved = travel(touch, event);
    const { taken, held, x } = take();
    if (held) {
      held.samples.push({ x: touch.clientX, at: event.timeStamp });
      const commits = dragCommits({
        distance: (touch.clientX - x) * held.sign, speed: releaseSpeed(held.samples) * held.sign, width: held.drawer.width,
      }) && swipeAction(held.direction, state()) === held.action && !selecting() && !overlayOpen();
      held.drawer.release(commits ? actions[held.action] : null);
      return;
    }
    const direction = swipeDirection(moved);
    if (!direction || taken[direction] || selecting() || overlayOpen()) return;
    const action = swipeAction(direction, state());
    actions[action]?.();
  }

  root.addEventListener("touchstart", start, { passive: true });
  globalThis.window?.addEventListener?.("pointerdown", look, true);
  return () => {
    drop();
    globalThis.window?.removeEventListener?.("pointerdown", look, true);
  };
}
