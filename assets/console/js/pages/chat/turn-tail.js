// What closes an assistant turn below its segments: the error line, the Stopped note or the empty-response note.

import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { errorLine } from "../../components/states.js";
import { TURN_STATUS, describeTurnError } from "./turn-status.js";

/** Nodes for the end of a turn (empty while it is still running or finished with text). */
export function buildTurnTail({ status, hasText, errorMessage = null, backgroundChild = false }) {
  if (status === TURN_STATUS.FAILED) return [errorLine(describeTurnError(errorMessage, { backgroundChild }) || t("Turn failed"))];
  if (status === TURN_STATUS.STOPPED) {
    return [hasText
      ? el("p", { class: "muted small chat-stopped-note" }, t("Stopped"))
      : el("span", { class: "muted small" }, t("Stopped"))];
  }
  if (!hasText) return [el("span", { class: "muted small" }, t("(empty response)"))];
  return [];
}
