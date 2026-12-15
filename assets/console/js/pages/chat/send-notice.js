import { el } from "../../core/dom.js";
import { errorLine } from "../../components/states.js";
import { CONSENT_LABEL } from "./selection/workspace-model.js";
import { HANDOFF_CONSENT_LABEL } from "./helpers.js";

/**
 * The strip peeking out above the composer box: everything about what the next send will do. The fork notice (run
 * target changed, preview detail, blocked reason), the two consents for a model that may train on the data (this
 * conversation, this folder) on one line, and the folder note. Hidden when it has nothing to show.
 *
 * Each source pushes its own part (`setFork`, `setHandoff`, `setFolder`); the strip only draws what it was given.
 * @returns {{ node: HTMLElement, setFork: Function, patchFork: Function, setHandoff: Function, setFolder: Function }}
 */
export function mountSendNotice() {
  const node = el("div", { class: "chat-send-notice", hidden: true, "aria-live": "polite" });
  const forkLine = el("div", { class: "chat-send-notice-fork", hidden: true });
  const handoffBox = el("input", { type: "checkbox", "aria-label": HANDOFF_CONSENT_LABEL });
  const handoffText = el("span", {});
  const handoffLabel = el("label", { class: "chat-send-consent", hidden: true }, handoffBox, handoffText);
  const folderBox = el("input", { type: "checkbox", "aria-label": CONSENT_LABEL });
  const folderText = el("span", {});
  const folderLabel = el("label", { class: "chat-send-consent", hidden: true }, folderBox, folderText);
  const consentLine = el("div", { class: "chat-send-notice-consent", hidden: true },
    el("span", { class: "chat-send-notice-lead" }, "This model may train on your data. Share with it:"),
    handoffLabel, folderLabel);
  // The strip is the one live region; its lines carry no role of their own.
  const noteLine = el("div", { class: "chat-send-notice-note", hidden: true });
  // Why Send is blocked (an invalid selection). Alone it stays the composer box's own tab; beside other content it joins the strip.
  const reasonLine = el("p", { class: "error chat-send-notice-reason", hidden: true });
  node.append(forkLine, consentLine, noteLine, reasonLine);

  let fork = null;
  let handoff = null;
  let folder = null;
  let reason = "";

  handoffBox.addEventListener("change", () => handoff?.onChange?.(handoffBox.checked));
  folderBox.addEventListener("change", () => folder?.onChange?.(folderBox.checked));

  function render() {
    const lines = [];
    if (fork) {
      if (fork.summary) lines.push(el("span", { class: "small" }, fork.summary));
      if (fork.detail) lines.push(el("span", { class: "small muted mono" }, fork.detail));
      if (fork.error) lines.push(errorLine(fork.error));
    }
    forkLine.replaceChildren(...lines);
    forkLine.hidden = !lines.length;

    handoffLabel.hidden = !handoff;
    if (handoff) {
      handoffBox.checked = Boolean(handoff.checked);
      const turns = Number.isFinite(handoff.turns) ? ` (${handoff.turns} ${handoff.turns === 1 ? "turn" : "turns"})` : "";
      handoffText.textContent = `this conversation${turns}`;
    }
    const offered = Boolean(folder?.consentable);
    folderLabel.hidden = !offered;
    if (offered) {
      folderBox.checked = Boolean(folder.consent);
      folderText.textContent = "share a folder with this model";
    }
    consentLine.hidden = !handoff && !offered;

    // While the folder consent is offered and not given, the chip already says "No folder".
    const note = folder?.note && !(offered && !folder.consent) ? folder.note : "";
    noteLine.textContent = note;
    noteLine.hidden = !note;

    node.hidden = forkLine.hidden && consentLine.hidden && noteLine.hidden;
    // The reason alone never opens the strip: the box's tab shows it then.
    reasonLine.hidden = node.hidden || !reason;
    reasonLine.textContent = reason;
  }

  return {
    node,
    /** @param {{ summary?: string, detail?: string, error?: string|null }|null} next */
    setFork(next) {
      fork = next;
      render();
    },
    patchFork(patch) {
      fork = { ...fork, ...patch };
      render();
    },
    /** @param {{ checked: boolean, turns?: number, onChange: (checked: boolean) => void }|null} next */
    setHandoff(next) {
      handoff = next;
      render();
    },
    /** @param {string} text the reason Send is blocked, "" for none */
    setReason(text) {
      reason = text || "";
      render();
    },
    /** @param {{ consentable: boolean, consent: boolean, note: string|null, onChange: (checked: boolean) => void }|null} next */
    setFolder(next) {
      folder = next;
      render();
    },
  };
}
