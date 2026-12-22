import { el } from "../../core/dom.js";
import { CONSENT_LABEL } from "./selection/workspace-model.js";
import { HANDOFF_CONSENT_LABEL } from "./helpers.js";

/**
 * The strip peeking out above the composer box: the two consents for a model that may train on the data (this
 * conversation, this folder) on one line, and the folder note. Hidden when it has nothing to show. (The fork notice
 * stays in the conversation's banner.)
 *
 * Each source pushes its own part (`setHandoff`, `setFolder`, `setReason`); the strip only draws what it was given.
 * @returns {{ node: HTMLElement, setHandoff: Function, setFolder: Function, setFiles: Function, setReason: Function }}
 */
export function mountSendNotice() {
  const node = el("div", { class: "chat-send-notice", hidden: true, "aria-live": "polite" });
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
  // Shown only with attached files, under the consent they need.
  const filesLine = el("div", { class: "chat-send-notice-note", hidden: true });
  node.append(consentLine, filesLine, noteLine, reasonLine);

  let handoff = null;
  let folder = null;
  let reason = "";
  let files = "";

  handoffBox.addEventListener("change", () => handoff?.onChange?.(handoffBox.checked));
  folderBox.addEventListener("change", () => folder?.onChange?.(folderBox.checked));

  function render() {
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

    filesLine.textContent = files;
    filesLine.hidden = !(files && offered);

    node.hidden = consentLine.hidden && noteLine.hidden;
    // The reason alone never opens the strip: the box's tab shows it then.
    reasonLine.hidden = node.hidden || !reason;
    reasonLine.textContent = reason;
  }

  return {
    node,
    /** @param {{ checked: boolean, turns?: number, onChange: (checked: boolean) => void }|null} next */
    setHandoff(next) {
      handoff = next;
      render();
    },
    /** @param {string} text what the folder consent means for the attached files, "" without files */
    setFiles(text) {
      files = text || "";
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
