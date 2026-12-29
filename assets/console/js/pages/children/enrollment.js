// The "Enroll a child" card: issue a code, show where the child dials, and hand the code over safely.

import { api } from "../../core/api.js";
import { writeClipboard } from "../../core/clipboard.js";
import { el } from "../../core/dom.js";
import { clockLabel } from "../../core/format.js";
import { t } from "../../core/i18n.js";
import { readHealth, reloadAfterRestart } from "../../core/restart.js";
import { card } from "../../components/card.js";
import { field, textInput } from "../../components/form.js";
import { errorLine, notice } from "../../components/states.js";
import {
  FALLBACK_ADDRESS_HINT, LOOPBACK_WARNING, NOT_LISTENING_HINT,
  enrollCommand, installCommand, isLoopbackAddress, maskCode,
} from "./enrollment-model.js";

const NAME_PATTERN = "[A-Za-z0-9][A-Za-z0-9_.-]{0,63}";

async function copyText(text, status, done) {
  const copied = await writeClipboard(text);
  // Clear first so screen readers announce the same message again on a repeated click.
  status.textContent = "";
  status.className = copied ? "hint" : "error";
  status.textContent = copied ? done : t("Could not copy. Show the code and select it manually.");
}

/** The issued code, masked until "Show"; `result.replaceChildren` swaps it on every new issue. */
function issuedView(issued, name) {
  let shown = false;
  const code = el("p", { class: "mono enroll-code" }, maskCode(issued.code));
  const copyStatus = el("span", { class: "hint", role: "status" });
  // The label itself says the state, so no aria-pressed (a pressed "Hide" would read backwards).
  const toggle = el("button", { class: "btn btn-sm", type: "button" }, t("Show code"));
  toggle.addEventListener("click", () => {
    shown = !shown;
    code.textContent = shown ? issued.code : maskCode(issued.code);
    toggle.textContent = shown ? t("Hide code") : t("Show code");
  });
  const copyCode = el("button", { class: "btn btn-sm", type: "button" }, t("Copy code"));
  copyCode.addEventListener("click", () => copyText(issued.code, copyStatus, t("Code copied")));
  const copyCommand = el("button", { class: "btn btn-sm", type: "button" }, t("Copy command"));
  copyCommand.addEventListener("click", () => copyText(enrollCommand(issued.code, name), copyStatus, t("Command copied")));
  // Older hosts, and hosts that take releases from another repository, send no installer.
  const installer = issued.installer?.url && issued.installer.version ? issued.installer : null;
  const copyInstall = installer
    ? el("button", { class: "btn btn-sm btn-primary", type: "button" }, t("Copy Linux install command")) : null;
  copyInstall?.addEventListener("click", () =>
    copyText(installCommand(installer, issued.code, name), copyStatus, t("Install command copied")));
  const lines = [];
  if (issued.address) lines.push(el("p", { class: "hint" }, t("Child connects to: "), el("span", { class: "mono" }, issued.address)));
  if (issued.expires_at) {
    const minutes = Math.round(Number(issued.expires_in) / 60);
    const validity = minutes > 0 ? t` (valid for ${minutes} minute${minutes === 1 ? "" : "s"})` : "";
    lines.push(el("p", { class: "hint" }, t`Expires at ${clockLabel(issued.expires_at)}${validity}`));
  }
  if (!lines.length) lines.push(el("p", { class: "hint" }, t("Enrollment code issued.")));
  const parts = [...lines];
  if (isLoopbackAddress(issued.address)) parts.push(notice(LOOPBACK_WARNING));
  parts.push(code, el("div", { class: "enroll-actions" }, copyInstall, toggle, copyCode, copyCommand, copyStatus));
  parts.push(el("p", { class: "hint" }, installer
    ? t("New Linux x64 machine: paste the install command into its terminal; it installs the child and enrolls it. Where the child is already installed, use Copy command.")
    : t("Copy command enrolls a machine where the child is already installed.")),
  el("p", { class: "hint" }, t("On Windows: run the Kotoyose installer there, choose Child, and paste the code.")));
  return parts;
}

const ADDRESS_KINDS = { tailscale: t("Tailscale"), network: t("Same network") };

/** One button that opens the Host for children, where its settings are kept in a file the Console may change. */
function listenerSetup(defaults) {
  const status = errorLine();
  const turnOn = el("button", { class: "btn btn-primary", type: "button" },
    defaults.waiting ? t("Restart") : t("Turn on and restart"));
  const view = el("div", { class: "form enroll-setup" },
    el("p", {}, defaults.waiting
      ? t("Children can connect after Kotoyose is restarted.")
      : t("To use another PC or server from here, first let it connect to this machine.")),
    defaults.error ? notice(t`The port for children could not be used: ${defaults.error}`) : null,
    el("p", { class: "hint" }, t("Only machines you give a code to can connect. Kotoyose restarts when running chats finish."),
      defaults.windows ? [" ", t("If Windows asks about network access, choose Allow.")] : null),
    status,
    el("div", { class: "form-actions" }, turnOn));
  turnOn.addEventListener("click", async () => {
    if (turnOn.disabled) return;
    turnOn.disabled = true;
    status.textContent = "";
    try {
      const before = await readHealth();
      if (!defaults.waiting) await api.enableChildListener();
      await api.hostRestart(false);
      view.replaceChildren(el("p", { class: "hint", role: "status" }, t("Restarting… This page opens again by itself.")));
      await reloadAfterRestart(view, before);
    } catch (error) {
      status.textContent = error.message;
      turnOn.disabled = false;
    }
  });
  return view;
}

export function enrollmentCard() {
  const name = textInput("", { required: true, pattern: NAME_PATTERN, maxlength: 64, "aria-label": t("Child name") }, { mono: false });
  const address = textInput("", { placeholder: FALLBACK_ADDRESS_HINT, "aria-label": t("Address children dial") });
  const defaultsNote = el("div", { class: "enroll-result", hidden: true });
  const status = el("p", { class: "hint", role: "status" });
  const result = el("div", { class: "enroll-result", hidden: true });
  const issue = el("button", { class: "btn btn-primary", type: "button" }, t("Issue enrollment code"));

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
  const choices = el("div", { class: "chips enroll-addresses" });
  const showDefaults = async () => {
    try {
      defaults = await api.childEnrollmentDefaults();
      if (defaults?.can_enable && defaults.listening === false) {
        form.replaceWith(listenerSetup(defaults));
        return;
      }
      if (defaults?.default_address) address.placeholder = defaults.default_address;
      choices.replaceChildren(...(defaults?.addresses ?? []).map((own) =>
        el("button", { class: "btn btn-sm enroll-address", type: "button", onclick: () => {
          address.value = own.address;
          renderNotes();
        } }, ADDRESS_KINDS[own.kind] ?? own.kind, " ", el("span", { class: "mono" }, own.address))));
    } catch {
      // The placeholder keeps its generic example when the defaults cannot be read.
    }
    renderNotes();
  };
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
      if (!slug || !new RegExp(`^${NAME_PATTERN}$`).test(slug)) throw new Error(t("A child name slug is required."));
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
  const form = el("div", { class: "form" },
    field(t("Child name"), name, { hint: el("span", { class: "hint" }, t("Letters, digits, dot, dash and underscore; used as the place name child:<name>.")) }),
    field(t("Address in the enrollment code"), address, { hint: el("span", { class: "hint" }, t("Where the child dials this host, as host:port. A pasted Console URL is turned into that form. Leave empty to use the address shown here.")) }),
    choices,
    defaultsNote,
    el("div", { class: "form-actions" }, status, issue),
    result);
  showDefaults();
  return card({ title: t("Enroll a child"), body: form });
}
