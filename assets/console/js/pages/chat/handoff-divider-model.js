import { t } from "../../core/i18n.js";

const LEGACY_PREFIX = "Previous conversation:\n";

export function forkFields(fields, preview) {
  return { ...fields, handoff: {
    source_session: preview.source_conversation_key,
    source_provider: preview.source_provider,
    source_runtime_session_id: preview.source_runtime_session_id,
  } };
}

/** The request fields with the one-time consent to hand the conversation to a model that may train on it. */
export function withHandoffConsent(fields, consent) {
  return consent ? { ...fields, selection: { ...fields.selection, allow_training_handoff: true } } : fields;
}

/**
 * What the banner says when the server will continue an imported Claude Code session natively (preview.native):
 * the whole session context carries over, so there is no turn count or transcript size to show.
 */
export function nativeImportBanner(preview) {
  if (preview?.native !== true) return null;
  return {
    summary: t("Imported Claude Code session — sending continues it in a new conversation with its full context."),
    detail: t("The original session file is not modified."),
  };
}

export function dividerModel(record) {
  if (record.kind === "rewind") {
    const count = record.turns_total;
    const countText = record.mode === "handoff"
      ? t`${count} ${count === 1 ? "turn" : "turns"} carried` : t`${count} ${count === 1 ? "turn" : "turns"} kept`;
    const truncated = record.kept_truncated ? t(" · history truncated") : "";
    // A fork keeps every turn, so it has no cut to quote.
    const fork = record.cut_preview == null;
    const label = fork
      ? `⑂ Forked · ${countText}${truncated}`
      : t`↺ Rewound from "${record.cut_preview}" · ${countText}${truncated}`;
    return { label, rewind: true, fork, countText, preview: record.cut_preview ?? null, truncated: Boolean(record.kept_truncated), file: record.file ?? null, tail: record.tail ?? null };
  }
  const count = record.turns_included;
  const countText = t`${count} ${count === 1 ? "turn" : "turns"} carried`;
  return {
    label: `${record.from} → ${record.to} · ${countText}`,
    from: record.from,
    to: record.to,
    countText,
    file: record.file ?? null,
    tail: record.tail ?? null,
  };
}

export function legacyHandoff(prompt, model) {
  if (!prompt?.startsWith(LEGACY_PREFIX)) return null;
  const body = prompt.slice(LEGACY_PREFIX.length);
  // 旧形式に終端マーカーはない。最後の空行を使うため、複数段落の依頼は正確に分離できない。
  const boundary = body.lastIndexOf("\n\n");
  const assistant = body.indexOf("\nAssistant: ");
  if (assistant < 0 || boundary <= assistant) return null;
  const tail = body.slice(0, boundary);
  return {
    prompt: body.slice(boundary + 2),
    record: {
      from: t("Previous model"),
      to: model || t("Current model"),
      turns_included: [...tail.matchAll(/^User: /gm)].length,
      tail,
    },
  };
}
