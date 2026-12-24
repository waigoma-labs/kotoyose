// What closing this window would throw away. The desktop app restarts itself after an update only when the answer is
// "nothing" (components/update-notice.js tells it), so anything in doubt counts.
//
// State kept in memory is answered for by its owner (`keepsUnsaved`). What was typed or chosen in the page is read from
// the DOM here, from `watchEdits` on. In the markup, `data-editing` marks something being edited, and
// `data-unsaved="own"` a part whose owner answers for what is lost there (or where nothing is).

const DIALOGS = 'dialog[open], [role="dialog"], [role="alertdialog"], [aria-modal="true"]';
const OWN = '[data-unsaved="own"]';
const TEXT_TYPES = new Set([null, "", "text", "password", "email", "number", "url", "tel", "date", "time", "datetime-local"]);
// A search box loses nothing worth keeping; a file input's files are the attachments, which their owner answers for.
const IGNORED_TYPES = new Set(["search", "file", "button", "submit", "reset", "hidden", "image"]);

const checks = new Set();
// Text fields: the value each had when it was first reached.
let before = new WeakMap();
// Controls and forms the owner changed.
const edited = new Set();
// The file input whose dialog is open.
let picker = null;

/** `check` returns true while its owner holds something a reload would lose. Returns a function that removes it. */
export function keepsUnsaved(check) {
  checks.add(check);
  return () => checks.delete(check);
}

const inputType = (node) => node.getAttribute("type");
const isText = (node) => node.tagName === "TEXTAREA" || (node.tagName === "INPUT" && TEXT_TYPES.has(inputType(node)));
const isControl = (node) => node?.tagName === "TEXTAREA" || node?.tagName === "SELECT"
  || (node?.tagName === "INPUT" && !IGNORED_TYPES.has(inputType(node)));

/** Starts noting what is typed and chosen in `doc`. */
export function watchEdits(doc = globalThis.document) {
  const listen = (name, handle) => doc.addEventListener(name, (event) => handle(event.target), true);
  listen("focusin", (node) => {
    if (isControl(node) && isText(node) && !before.has(node)) before.set(node, node.value);
  });
  const change = (node) => {
    if (node === picker) picker = null;
    else if (isControl(node)) edited.add(node);
  };
  listen("input", change);
  listen("change", change);
  listen("click", (node) => {
    if (node?.tagName === "INPUT" && inputType(node) === "file") {
      picker = node;
      return;
    }
    // A list in a form grows and shrinks with its buttons, without an input event.
    const button = node?.closest?.("button");
    const form = button?.getAttribute("type") === "button" ? button.closest("form") : null;
    if (form) edited.add(form);
  });
  // The file dialog was closed without a choice.
  listen("cancel", (node) => {
    if (node === picker) picker = null;
  });
}

function changed(node) {
  if (!isText(node)) return true;
  return node.value !== (before.has(node) ? before.get(node) : node.defaultValue);
}

/** True while closing the window could lose something, and when that cannot be told. */
export function hasUnsavedWork(doc = globalThis.document) {
  try {
    for (const check of checks) if (check()) return true;
    if (Array.from(doc.querySelectorAll(DIALOGS)).some((node) => !node.closest("[hidden]"))) return true;
    if (doc.querySelector("[data-editing]") || picker?.isConnected) return true;
    for (const node of edited) {
      // A page or a form that is gone took its edits with it.
      if (!node.isConnected) edited.delete(node);
      else if (!node.closest(OWN) && changed(node)) return true;
    }
    return false;
  } catch {
    return true;
  }
}

export function _resetForTest() {
  checks.clear();
  edited.clear();
  before = new WeakMap();
  picker = null;
}
