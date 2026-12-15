// The "Enroll a child" card: issue a code, show where the child dials, and hand the code over safely.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { clockLabel } from "../../core/format.js";
import { card } from "../../components/card.js";
import { field, textInput } from "../../components/form.js";
import { notice } from "../../components/states.js";
import {
  FALLBACK_ADDRESS_HINT, LOOPBACK_WARNING, NOT_LISTENING_HINT,
  enrollCommand, isLoopbackAddress, maskCode,
} from "./enrollment-model.js";

const NAME_PATTERN = "[A-Za-z0-9][A-Za-z0-9_.-]{0,63}";

/** `navigator.clipboard` exists only in secure contexts; a Console opened over plain http on a LAN address falls back to `execCommand`. */
async function writeClipboard(text) {
  if (globalThis.navigator?.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fall through to the legacy path (permission denied, unfocused document, …).
    }
  }
  const scratch = el("textarea", { readonly: true, "aria-hidden": "true", style: "position:fixed;top:0;left:0;opacity:0" });
  scratch.value = text;
  const focused = document.activeElement;
  document.body.append(scratch);
  scratch.focus();
  scratch.select();
  try {
    return document.execCommand("copy");
  } catch {
    return false;
  } finally {
    scratch.remove();
    focused?.focus?.();
  }
}

async function copyText(text, status, done) {
  const copied = await writeClipboard(text);
  // Clear first so screen readers announce the same message again on a repeated click.
  status.textContent = "";
  status.className = copied ? "hint" : "error";
  status.textContent = copied ? done : "Could not copy. Show the code and select it manually.";
}

/** The issued code, masked until "Show"; `result.replaceChildren` swaps it on every new issue. */
function issuedView(issued, name) {
  let shown = false;
  const code = el("p", { class: "mono enroll-code" }, maskCode(issued.code));
  const copyStatus = el("span", { class: "hint", role: "status" });
  // The label itself says the state, so no aria-pressed (a pressed "Hide" would read backwards).
  const toggle = el("button", { class: "btn btn-sm", type: "button" }, "Show code");
  toggle.addEventListener("click", () => {
    shown = !shown;
    code.textContent = shown ? issued.code : maskCode(issued.code);
    toggle.textContent = shown ? "Hide code" : "Show code";
  });
  const copyCode = el("button", { class: "btn btn-sm", type: "button" }, "Copy code");
  copyCode.addEventListener("click", () => copyText(issued.code, copyStatus, "Code copied"));
  const copyCommand = el("button", { class: "btn btn-sm", type: "button" }, "Copy command");
  copyCommand.addEventListener("click", () => copyText(enrollCommand(issued.code, name), copyStatus, "Command copied"));
  const lines = [];
  if (issued.address) lines.push(el("p", { class: "hint" }, "Child connects to: ", el("span", { class: "mono" }, issued.address)));
  if (issued.expires_at) {
    const minutes = Math.round(Number(issued.expires_in) / 60);
    const validity = minutes > 0 ? ` (valid for ${minutes} minute${minutes === 1 ? "" : "s"})` : "";
    lines.push(el("p", { class: "hint" }, `Expires at ${clockLabel(issued.expires_at)}${validity}`));
  }
  if (!lines.length) lines.push(el("p", { class: "hint" }, "Enrollment code issued."));
  const parts = [...lines];
  if (isLoopbackAddress(issued.address)) parts.push(notice(LOOPBACK_WARNING));
  parts.push(code, el("div", { class: "enroll-actions" }, toggle, copyCode, copyCommand, copyStatus));
  return parts;
}

export function enrollmentCard() {
  const name = textInput("", { required: true, pattern: NAME_PATTERN, maxlength: 64, "aria-label": "Child name" }, { mono: false });
  const address = textInput("", { placeholder: FALLBACK_ADDRESS_HINT, "aria-label": "Address children dial" });
  const defaultsNote = el("div", { class: "enroll-result", hidden: true });
  const status = el("p", { class: "hint", role: "status" });
  const result = el("div", { class: "enroll-result", hidden: true });
  const issue = el("button", { class: "btn btn-primary", type: "button" }, "Issue enrollment code");

  let defaults = null;
  let issuedAddress = null;
  // The loopback warning follows the address the code would carry: the typed one, else the host's default.
  // It moves into the result while that result shows a code for the same address, so it is not shown twice.
  const renderNotes = () => {
    const effective = address.value.trim() || defaults?.default_address;
    const notes = [];
    if (defaults?.listening === false) notes.push(notice(NOT_LISTENING_HINT));
    if (isLoopbackAddress(effective) && effective !== issuedAddress) notes.push(notice(LOOPBACK_WARNING));
    defaultsNote.replaceChildren(...notes);
    defaultsNote.hidden = !notes.length;
  };
  address.addEventListener("input", renderNotes);
  const showDefaults = async () => {
    try {
      defaults = await api.childEnrollmentDefaults();
      if (defaults?.default_address) address.placeholder = defaults.default_address;
    } catch {
      // The placeholder keeps its generic example when the defaults cannot be read.
    }
    renderNotes();
  };
  showDefaults();

  issue.addEventListener("click", async () => {
    if (issue.disabled) return;
    issue.disabled = true;
    status.className = "hint";
    status.textContent = "";
    result.replaceChildren();
    result.hidden = true;
    issuedAddress = null;
    try {
      const slug = name.value.trim();
      if (!slug || !new RegExp(`^${NAME_PATTERN}$`).test(slug)) throw new Error("A child name slug is required.");
      const issued = await api.enrollChild(slug, address.value.trim());
      result.replaceChildren(...issuedView(issued, slug));
      result.hidden = false;
      issuedAddress = issued.address || null;
    } catch (error) {
      status.className = "error";
      status.textContent = error.message;
    } finally {
      issue.disabled = false;
      renderNotes();
    }
  });
  return card({
    title: "Enroll a child",
    body: el("div", { class: "form" },
      field("Child name", name, { hint: el("span", { class: "hint" }, "Letters, digits, dot, dash and underscore; used as the place name child:<name>.") }),
      field("Address in the enrollment code", address, { hint: el("span", { class: "hint" }, "Where the child dials this host. Leave empty to use the address shown here.") }),
      defaultsNote,
      el("div", { class: "form-actions" }, status, issue),
      result),
  });
}
