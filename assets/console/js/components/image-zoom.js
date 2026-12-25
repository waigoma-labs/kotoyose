// Zooming and moving one image inside the overlay that shows it. Positions are CSS px from the overlay's centre, where
// the image sits when it is not zoomed; `view` is `{ scale, x, y }`.

export const FIT = Object.freeze({ scale: 1, x: 0, y: 0 });
const STEP = 1.5;
const CLICK_SCALE = 2.5;
const MIN_MAX_SCALE = 4;
/** Movement up to here is a click or a tap, not a drag. */
const SLOP = 6;
const DOUBLE_TAP_MS = 300;
const DOUBLE_TAP_DISTANCE = 30;

/** Keeps the image over the overlay: an edge is never dragged past the overlay's own, and what fits is centred. */
export function clampView({ scale, x, y }, image, box) {
  const reach = (size, room) => Math.max(0, (size * scale - room) / 2);
  const within = (value, limit) => Math.min(limit, Math.max(-limit, value)) || 0;
  return { scale, x: within(x, reach(image.width, box.width)), y: within(y, reach(image.height, box.height)) };
}

/** `view` at another scale, with what is under `point` staying there. */
export function zoomAt(view, scale, point) {
  const ratio = scale / view.scale;
  return { scale, x: point.x - (point.x - view.x) * ratio, y: point.y - (point.y - view.y) * ratio };
}

/** Far enough to see each pixel of a large image, and always a real enlargement of a small one. */
export const maxScale = (naturalWidth, shownWidth) => Math.max(MIN_MAX_SCALE, shownWidth > 0 ? (naturalWidth / shownWidth) * 2 : 0);

/**
 * Wheel, pinch, drag, click (mouse), double tap (touch) and the + - 0 keys on `image` inside `overlay`.
 * `onKey(event)` answers whether it took the key; `wasDrag()` whether the click being handled ended a drag.
 */
export function mountImageZoom(overlay, image, { now = () => performance.now() } = {}) {
  let view = FIT;
  const pointers = new Map();
  let start = null;
  let moved = false;
  let lastTap = null;

  // The size without the zoom: offsetWidth ignores transforms.
  const size = () => ({ width: image.offsetWidth, height: image.offsetHeight });
  const box = () => ({ width: overlay.clientWidth, height: overlay.clientHeight });
  const fromCentre = ({ clientX, clientY }) => {
    const rect = overlay.getBoundingClientRect();
    return { x: clientX - rect.left - rect.width / 2, y: clientY - rect.top - rect.height / 2 };
  };

  function show(next) {
    const scale = Math.min(maxScale(image.naturalWidth, image.offsetWidth), Math.max(1, next.scale));
    view = scale === 1 ? FIT : clampView({ ...next, scale }, size(), box());
    image.style.transform = scale === 1 ? "" : `translate(${view.x}px, ${view.y}px) scale(${scale})`;
    overlay.classList.toggle("is-zoomed", scale > 1);
  }
  const zoomTo = (scale, point = { x: 0, y: 0 }) => {
    const limited = Math.min(maxScale(image.naturalWidth, image.offsetWidth), Math.max(1, scale));
    show(zoomAt(view, limited, point));
  };
  const toggle = (point) => (view.scale > 1 ? show(FIT) : zoomTo(CLICK_SCALE, point));

  const spread = () => {
    const [a, b] = [...pointers.values()];
    return { middle: { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 }, distance: Math.max(1, Math.hypot(a.x - b.x, a.y - b.y)) };
  };
  // A stroke is measured from here: again whenever a finger joins or leaves, so the image does not jump.
  const restart = () => {
    start = { view, ...(pointers.size > 1 ? spread() : { middle: [...pointers.values()][0] }) };
  };

  overlay.addEventListener("wheel", (event) => {
    event.preventDefault();
    // A trackpad's pinch comes as a wheel with ctrlKey and small steps.
    zoomTo(view.scale * Math.exp(-event.deltaY * (event.ctrlKey ? 0.01 : 0.0015) * (event.deltaMode === 1 ? 16 : 1)), fromCentre(event));
  }, { passive: false });

  overlay.addEventListener("pointerdown", (event) => {
    if (event.button || pointers.size >= 2) return;
    if (!pointers.size) moved = false;
    pointers.set(event.pointerId, fromCentre(event));
    if (pointers.size > 1) moved = true;
    restart();
  });
  overlay.addEventListener("pointermove", (event) => {
    if (!pointers.has(event.pointerId)) return;
    pointers.set(event.pointerId, fromCentre(event));
    if (pointers.size > 1) {
      const { middle, distance } = spread();
      const zoomed = zoomAt(start.view, Math.max(1, start.view.scale * (distance / start.distance)), start.middle);
      show({ ...zoomed, x: zoomed.x + middle.x - start.middle.x, y: zoomed.y + middle.y - start.middle.y });
      return;
    }
    const point = pointers.get(event.pointerId);
    const dx = point.x - start.middle.x;
    const dy = point.y - start.middle.y;
    if (!moved && Math.hypot(dx, dy) <= SLOP) return;
    if (!moved) {
      moved = true;
      // Only now: capturing at the start would make every click a click on the backdrop.
      overlay.setPointerCapture?.(event.pointerId);
    }
    if (view.scale > 1) show({ ...view, x: start.view.x + dx, y: start.view.y + dy });
  });
  const lift = (event) => {
    if (!pointers.delete(event.pointerId)) return;
    if (pointers.size) restart();
  };
  overlay.addEventListener("pointerup", lift);
  overlay.addEventListener("pointercancel", lift);

  image.addEventListener("dragstart", (event) => event.preventDefault());
  image.addEventListener("click", (event) => {
    if (moved) return;
    const point = fromCentre(event);
    if (event.pointerType !== "touch") {
      toggle(point);
      return;
    }
    const at = now();
    const twice = lastTap && at - lastTap.at <= DOUBLE_TAP_MS
      && Math.hypot(point.x - lastTap.point.x, point.y - lastTap.point.y) <= DOUBLE_TAP_DISTANCE;
    lastTap = twice ? null : { at, point };
    if (twice) toggle(point);
  });

  function onKey(event) {
    if (event.ctrlKey || event.metaKey || event.altKey) return false;
    if (event.key === "+" || event.key === "=") zoomTo(view.scale * STEP);
    else if (event.key === "-") zoomTo(view.scale / STEP);
    else if (event.key === "0") show(FIT);
    else return false;
    return true;
  }

  return { onKey, wasDrag: () => moved, view: () => view };
}
