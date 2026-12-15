// The "Enroll a child" card: issue a code, show where the child dials, and hand the code over safely.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { card } from "../../components/card.js";
import { field, textInput } from "../../components/form.js";
import { notice } from "../../components/states.js";
import {
  FALLBACK_ADDRESS_HINT, LOOPBACK_WARNING, NOT_LISTENING_HINT,
  enrollCommand, isLoopbackAddress, maskCode,
} from "./enrollment-model.js";

const NAME_PATTERN = "[A-Za-z0-9][A-Za-z0-9_.-]{0,63}";

async function copyText(text, status, done) {
  try {
    await navigator.clipboard.writeText(text);
    status.className = "hint";
    status.textContent = done;
  } catch {
    status.className = "error";
    status.textContent = "Could not copy. Show the code and select it manually.";
  }
}

/** The issued code, masked until "Show"; `result.replaceChildren` swaps it on every new issue. */
function issuedView(issued, name) {
  let shown = false;
  const code = el("p", { class: "mono enroll-code" }, maskCode(issued.code));
  const copyStatus = el("span", { class: "hint", role: "status" });
  const toggle = el("button", { class: "btn btn-sm", type: "button", "aria-pressed": "false" }, "Show");
  toggle.addEventListener("click", () => {
    shown = !shown;
    code.textContent = shown ? issued.code : maskCode(issued.code);
    toggle.textContent = shown ? "Hide" : "Show";
    toggle.setAttribute("aria-pressed", String(shown));
  });
  const copyCode = el("button", { class: "btn btn-sm", type: "button" }, "Copy code");
  copyCode.addEventListener("click", () => copyText(issued.code, copyStatus, "Copied"));
  const copyCommand = el("button", { class: "btn btn-sm", type: "button" }, "Copy command");
  copyCommand.addEventListener("click", () => copyText(enrollCommand(issued.code, name), copyStatus, "Copied"));
  const lines = [];
  if (issued.address) lines.push(el("p", { class: "hint" }, "Child connects to: ", el("span", { class: "mono" }, issued.address)));
  if (issued.expires_at) lines.push(el("p", { class: "hint" }, `Expires ${issued.expires_at}`));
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

  const showDefaults = async () => {
    try {
      const defaults = await api.childEnrollmentDefaults();
      if (defaults?.default_address) address.placeholder = defaults.default_address;
      const notes = [];
      if (defaults?.listening === false) notes.push(notice(NOT_LISTENING_HINT));
      if (isLoopbackAddress(defaults?.default_address)) notes.push(notice(LOOPBACK_WARNING));
      defaultsNote.replaceChildren(...notes);
      defaultsNote.hidden = !notes.length;
    } catch {
      // The placeholder keeps its generic example when the defaults cannot be read.
    }
  };
  showDefaults();

  issue.addEventListener("click", async () => {
    if (issue.disabled) return;
    issue.disabled = true;
    status.className = "hint";
    status.textContent = "";
    result.replaceChildren();
    result.hidden = true;
    try {
      const slug = name.value.trim();
      if (!slug || !new RegExp(`^${NAME_PATTERN}$`).test(slug)) throw new Error("A child name slug is required.");
      const issued = await api.enrollChild(slug, address.value.trim());
      result.replaceChildren(...issuedView(issued, slug));
      result.hidden = false;
    } catch (error) {
      status.className = "error";
      status.textContent = error.message;
    } finally {
      issue.disabled = false;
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
