// The slide of a phone drawer and its backdrop, on their own or under a finger. The owner changes the open state at
// once; this only keeps the drawer on screen while it moves (`data-drawer-motion`, styled in the CSS), so no state ever
// waits for the movement to end. A timer ends it, because `transitionend` is not sent from a hidden tab.

import { PHONE, matches } from "../core/screen.js";

/** The CSS's transition durations. */
export const DRAWER_MS = Object.freeze({ open: 250, close: 200 });
const SPARE_MS = 50;
const MOTION = "data-drawer-motion";

// A close cut short by the page being drawn again (a conversation was chosen), for the new page to finish.
let interrupted = null;

/** `side` is where the drawer leaves to (-1 left, 1 right), and `media` is where the panel is a drawer. */
export function createDrawerMotion(panel, backdrop, { side, media = PHONE }) {
  const id = panel.getAttribute("id");
  const animates = () => matches(media) && matches("(prefers-reduced-motion: no-preference)");
  // Anything that moves the drawer takes a new turn, so a finger still down on an older one is ignored: the last wins.
  let turn = 0;
  let timer = null;
  let inerted = false;
  let closingSince = null;

  // Only what was made inert here is undone: the other drawer's background blocker uses the same property.
  function setInert(on) {
    if (on || inerted) panel.inert = on;
    inerted = on;
  }

  function mark(kind) {
    panel.setAttribute(MOTION, kind);
    backdrop.setAttribute(MOTION, kind);
  }

  function unstyle() {
    panel.style.removeProperty("transform");
    panel.style.removeProperty("transition-delay");
    backdrop.style.removeProperty("opacity");
    backdrop.style.removeProperty("transition-delay");
  }

  function stop() {
    turn += 1;
    clearTimeout(timer);
    closingSince = null;
  }

  /** Ends any movement now: the drawer is just open or closed. */
  function rest() {
    stop();
    panel.removeAttribute(MOTION);
    backdrop.removeAttribute(MOTION);
    unstyle();
    setInert(false);
  }

  /** `apply` changes the open state to `open`; what it changes on screen slides there. */
  function slide(open, apply) {
    if (!animates()) {
      rest();
      apply();
      return;
    }
    stop();
    setInert(false);
    mark("slide");
    // The starting position has to be worked out before it changes, or nothing slides.
    void panel.offsetWidth;
    apply();
    unstyle();
    // A leaving drawer is out of reach from the start, not from when it is gone.
    setInert(!open);
    if (!open) closingSince = performance.now();
    timer = setTimeout(rest, (open ? DRAWER_MS.open : DRAWER_MS.close) + SPARE_MS);
  }

  /**
   * Hands the drawer, now `open` or not, to a finger. Null where nothing moves. `move(progress)` takes 0 (closed) to
   * 1 (open); `release(apply)` runs `apply` to change the state, or slides back without it.
   */
  function drag(open) {
    if (!animates()) return null;
    rest();
    mark("drag");
    const width = panel.offsetWidth;
    if (!width) {
      rest();
      return null;
    }
    setInert(!open);
    const mine = turn;
    return {
      width,
      move(progress) {
        if (mine !== turn) return;
        panel.style.transform = `translateX(${side * (1 - progress) * 100}%)`;
        backdrop.style.opacity = String(progress);
      },
      release(apply) {
        if (mine !== turn) return;
        apply?.();
        if (mine === turn) slide(open, () => {});
      },
    };
  }

  /** The page is going away. The old drawer is left as it is, still moving, until the new page replaces it. */
  function dispose() {
    if (closingSince !== null) interrupted = { id, since: closingSince };
    turn += 1;
    clearTimeout(timer);
  }

  /** Call once the new page is in the document: finishes the close the old page's drawer was in. */
  function resume() {
    const from = interrupted;
    if (from?.id !== id) return;
    interrupted = null;
    if (!animates()) return;
    const elapsed = performance.now() - from.since;
    if (elapsed >= DRAWER_MS.close) return;
    rest();
    mark("slide");
    panel.style.transform = "translateX(0%)";
    backdrop.style.opacity = "1";
    void panel.offsetWidth;
    // A negative delay starts the slide from where the old drawer had got to.
    panel.style.transitionDelay = backdrop.style.transitionDelay = `${-elapsed}ms`;
    panel.style.removeProperty("transform");
    backdrop.style.removeProperty("opacity");
    setInert(true);
    closingSince = from.since;
    timer = setTimeout(rest, DRAWER_MS.close - elapsed + SPARE_MS);
  }

  /** After a resize: nothing keeps moving on a screen that no longer has drawers. */
  function sync() {
    if (!animates()) rest();
  }

  return { slide, drag, rest, dispose, resume, sync };
}
