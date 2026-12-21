// One IntersectionObserver whose root follows where the scrolling happens: the list when it scrolls, the viewport
// (root null) when the page does. `reselect()` picks the root again (the window changed size) and moves the targets over.

/**
 * `getRoot()`: the scrolling element, or null for the viewport. `onIntersect(target)` runs for each watched element
 * that comes into view (and for one that is in view when watching starts). Without IntersectionObserver nothing runs.
 */
export function createRootedObserver({ getRoot, rootMargin, onIntersect }) {
  let observer = null;
  let observerRoot = null;
  const targets = new Set();

  function build() {
    if (typeof globalThis.IntersectionObserver !== "function") return;
    const root = getRoot();
    if (observer && observerRoot === root) return;
    observer?.disconnect();
    observerRoot = root;
    observer = new globalThis.IntersectionObserver((entries) => {
      for (const entry of entries) if (entry.isIntersecting) onIntersect(entry.target);
    }, { root, rootMargin });
    for (const target of targets) observer.observe(target);
  }

  return {
    /** Watch `target` (again: an observer reports only changes, so an element still in view needs this to be reported). */
    observe(target) {
      targets.add(target);
      build();
      observer?.unobserve(target);
      observer?.observe(target);
    },
    unobserve(target) {
      targets.delete(target);
      observer?.unobserve(target);
    },
    reselect: build,
    disconnect() {
      targets.clear();
      observer?.disconnect();
      observer = null;
    },
  };
}
