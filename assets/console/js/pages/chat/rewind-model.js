import { t } from "../../core/i18n.js";
import { stripNotices } from "./agent-notice.js";
import { savedFileItem } from "./file-attachment-model.js";
import { savedFiles, storedUserImages } from "./message-attachments.js";
import { isInProgressInteraction } from "./turn-status.js";

export const REWIND_CONFIRM_TITLE = t("Rewind to before this message?");
export const REWIND_CONFIRM_FORK = t("The conversation forks; the original stays in the sidebar.");
export const REWIND_CONFIRM_FILES = t("Only the conversation goes back — file changes stay.");
export const REWIND_CONFIRM = `${REWIND_CONFIRM_TITLE} ${REWIND_CONFIRM_FORK} ${REWIND_CONFIRM_FILES}`;

export const REWIND_LABEL = t("Rewind to before this message");

function hasUserContentInMessages(messages) {
  if (!Array.isArray(messages)) return false;
  return messages.some((message) => {
    if (message?.role !== "user") return false;
    if (typeof message.content === "string") {
      return Boolean(stripNotices(message.content));
    }
    if (Array.isArray(message.content)) {
      return message.content.some((part) => {
        if (!part) return false;
        if (part.type === "text") return Boolean(stripNotices(part.text));
        return true;
      });
    }
    return message.content === undefined;
  });
}

export function hasUserMessage(turn) {
  if (!turn || typeof turn !== "object") return false;
  const origin = turn.turn_origin ?? turn.metadata?.turn_origin;
  if (origin === "wake" || origin === "resume" || origin === "limit_resume") return false;
  return Boolean(
    stripNotices(turn.prompt)
    || turn.attachments?.length
    || hasUserContentInMessages(turn.metadata?.messages),
  );
}

export function canRewind(turn, { running, source }) {
  return Boolean(source && !running && turn.id != null && hasUserMessage(turn) && !isInProgressInteraction(turn));
}

export function rewindDraft({ source, provider, runtime, turns, inherited = [] }, turn) {
  const index = turns.findIndex(({ id }) => id === turn.id);
  if (index < 0) return null;
  // Host が付けたと記録したファイルだけを札に戻して `files` で送り直し、そのブロックを本文から外す。
  const saved = savedFiles(stripNotices(turn.prompt ?? ""), turn.metadata?.attached_files);
  const { text } = saved;
  const { images, total } = storedUserImages(turn);
  // 開き直した画面で拾った turn は `attachments` が空で、ファイルは本文のブロックだけにある。
  const own = turn.attachments ?? images;
  const attachments = own.some((item) => item.kind === "file") ? own : [...own, ...saved.files.map(savedFileItem)];
  const attachmentsMissing = (!turn.attachments && (total !== images.length || text.includes("<attached_file name=")))
    || (saved.unverified && !own.some((item) => item.kind === "file"));
  const kept = [...inherited, ...turns.slice(0, index)];
  return {
    request: {
      source_session: source,
      source_provider: provider ?? undefined,
      source_runtime_session_id: runtime ?? undefined,
      before_interaction: turn.id,
    },
    text,
    attachments,
    attachmentsMissing,
    kept,
    divider: {
      kind: "rewind",
      cut_preview: [...text].slice(0, 40).join(""),
      turns_total: kept.length,
    },
  };
}

/** A turn a fork can start from: finished normally (a running or failed one has nothing to continue from). */
const finished = (turn) => turn.status == null || turn.status === "completed";

/** Why the conversation cannot be forked right now, or null. A turn running elsewhere shows as in progress. */
export function forkBlocker({ turns, running }) {
  if (running || turns.some(isInProgressInteraction)) return t("Wait for the running turn to finish");
  return null;
}

/**
 * A new, unsent conversation that keeps the turns of `source` up to its last finished one: the rewind request with
 * `through_interaction` pinning that turn, so a turn that arrives later is not swept in. The composer text and
 * attachments of the conversation it replaces are carried over.
 */
export function forkDraft({ source, provider, runtime, turns, inherited = [], text = "", attachments = [] }) {
  const last = turns.findLastIndex(finished);
  const own = turns.slice(0, last + 1);
  const kept = [...inherited, ...own];
  if (!source || !kept.length) return null;
  const through = own.at(-1)?.id;
  return {
    request: {
      source_session: source,
      source_provider: provider ?? undefined,
      source_runtime_session_id: runtime ?? undefined,
      through_interaction: through ?? undefined,
    },
    text,
    attachments: attachments.slice(),
    attachmentsMissing: false,
    kept,
    divider: { kind: "rewind", cut_preview: null, turns_total: kept.length },
  };
}

export function rewindFields(fields, draft) {
  return draft ? { ...fields, rewind: draft.request } : fields;
}
