// 取り込み元の詳細ビュー (side peek 内): メタデータ・チェック・更新・連携解除・アイテム一覧・MCP 下書き操作。

import { api, encodeSegment } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { timeLabel } from "../../core/format.js";
import { counted, t } from "../../core/i18n.js";
import { statusChip } from "../../components/badge.js";
import { confirmButton } from "../../components/confirm.js";
import { field, formSection, textInput, validateName } from "../../components/form.js";
import { listRow } from "../../components/list.js";
import { errorLine, notice } from "../../components/states.js";
import { inspectionChip, inspectionDetails, runCheck } from "./inspection.js";
import { itemRoute, mcpServerSummary, sourceLabel, updateBadge } from "./model.js";

const DRAFTS_DESC = t("Added as drafts. Nothing runs until you enable one.");
const ITEM_KIND_LABELS = {
  skill: t("Skill"),
  mcp: "MCP",
};

/** `CheckView` (または null) から状態チップを描画する。`title` がある場合はホバー表示も付ける。 */
export function updateStatusChip(check) {
  const badge = updateBadge(check);
  const chip = statusChip({ tone: badge.tone, label: badge.label });
  if (badge.title) chip.setAttribute("title", badge.title);
  return chip;
}

function itemHref(item) {
  if (item?.present === false) return null;
  const route = itemRoute(item?.kind);
  return route && item?.name ? `#/${route}/${encodeSegment(item.name)}` : null;
}

/** What the check found, and the AI check for a source that is already imported. */
function inspectionSection(source, { inspectionModel = null, onInspected }) {
  if (source.kind === "declared") return null;
  const chip = el("div", {});
  const details = el("div", { class: "source-inspection-details", "aria-live": "polite" });
  const status = errorLine();
  const show = (checking) => {
    const options = { checking, model: inspectionModel, calls: "1–4", repeat: true, onCheck: run };
    chip.replaceChildren(inspectionChip(source.inspection, options));
    details.replaceChildren(...inspectionDetails(source.inspection, options));
  };
  async function run(step) {
    status.textContent = "";
    show(step ?? true);
    try {
      const inspection = await runCheck((ask) => api.inspectImportedSource(source.id, ask), step);
      await onInspected?.(inspection);
    } catch (error) {
      status.textContent = error?.message || String(error);
      show(false);
    }
  }
  show(false);
  return formSection({ title: t("Safety check"), fields: [chip, details, status] });
}

function metadataBlock(source) {
  const checkedAt = source.check?.checked_at
    ? el("span", { class: "small muted", title: source.check.checked_at }, timeLabel(source.check.checked_at))
    : null;
  return el("dl", { class: "kv" },
    el("dt", {}, t("Origin")),
    el("dd", { class: "mono" }, sourceLabel(source)),
    el("dt", {}, t("Version")),
    el("dd", {}, source.version ? el("span", { class: "chip" }, source.version) : "—"),
    el("dt", {}, t("Installed")),
    el("dd", {}, source.installed_at ? timeLabel(source.installed_at) : "—"),
    el("dt", {}, t("Last check")),
    el("dd", {}, el("span", { class: "source-check-value" }, updateStatusChip(source.check), checkedAt)),
  );
}


/** What forgetting would leave behind: the items that are still installed, in words. Null when there are none. */
function installedItems(source) {
  // A declared origin only describes an MCP server that was added by hand.
  if (source.kind === "declared") return null;
  const items = (source.items || []).filter((item) => item.present !== false);
  if (items.length === 0) return null;
  const count = (kind) => items.filter((item) => item.kind === kind).length;
  const [skills, mcps] = [count("skill"), count("mcp")];
  return {
    label: [skills && counted(skills, "skill"), mcps && counted(mcps, "MCP server")].filter(Boolean).join(t(" and ")),
    edited: items.filter((item) => item.modified).map((item) => item.name),
  };
}

/** Asks, in place of the buttons, whether the installed items go too. */
function forgetQuestion(installed, { onForget, onCancel }) {
  const status = errorLine();
  const choice = (label, className, run) => {
    const button = el("button", { class: className, type: "button" }, label);
    button.addEventListener("click", run);
    return button;
  };
  const forget = (deleteItems) => async () => {
    status.textContent = "";
    for (const button of buttons) button.disabled = true;
    try {
      await onForget(deleteItems);
    } catch (error) {
      status.textContent = error?.message || String(error);
      for (const button of buttons) button.disabled = false;
    }
  };
  const buttons = [
    choice(t("Forget and keep them"), "btn", forget(false)),
    choice(t("Forget and delete them"), "btn btn-danger", forget(true)),
    choice(t("Cancel"), "btn btn-ghost", onCancel),
  ];
  const root = el("div", { class: "source-forget", role: "group", "aria-label": t("Forget source") },
    el("p", { class: "source-forget-title" }, t`This source installed ${installed.label}. Delete them too?`),
    installed.edited.length
      ? el("p", { class: "hint" }, t`Your edits to ${installed.edited.join(", ")} would be lost.`)
      : null,
    el("div", { class: "inline-actions" }, ...buttons),
    status);
  return { root, focus: () => buttons[0].focus?.() };
}

function actionsBlock(source, { onChecked, onUpdate, onForgotten }) {
  const status = errorLine();
  const checkBtn = el("button", { class: "btn", type: "button", "data-source-action": "check" }, t("Check for updates"));
  // Declared origins cannot be re-imported, and an up-to-date source has nothing to update.
  const updateBtn = source.kind === "declared" || source.check?.state === "up_to_date"
    ? null
    : el("button", { class: "btn btn-primary", type: "button" }, t("Update…"));
  let forgetBtn = null;

  const setBusy = (busy) => {
    checkBtn.disabled = busy;
    if (updateBtn) updateBtn.disabled = busy;
    if (forgetBtn) forgetBtn.disabled = busy;
  };

  checkBtn.addEventListener("click", async () => {
    if (checkBtn.disabled) return;
    status.textContent = "";
    checkBtn.textContent = t("Checking…");
    setBusy(true);
    try {
      const result = await api.checkSource(source.id);
      await onChecked?.(result?.check ?? null);
    } catch (error) {
      status.textContent = error?.message || String(error);
      checkBtn.textContent = t("Check for updates");
      setBusy(false);
    }
  });

  if (updateBtn) {
    updateBtn.addEventListener("click", async () => {
      status.textContent = "";
      try {
        await onUpdate?.(source);
      } catch (error) {
        status.textContent = error?.message || String(error);
      }
    });
  }

  const forget = async (deleteItems) => {
    await api.forgetSource(source.id, { deleteItems });
    await onForgotten?.(source.id);
  };
  const installed = installedItems(source);
  const block = el("div", { class: "source-detail-actions" });
  if (installed) {
    forgetBtn = el("button", { class: "btn btn-quiet-danger", type: "button" }, t("Forget source…"));
    forgetBtn.addEventListener("click", () => {
      status.textContent = "";
      const question = forgetQuestion(installed, {
        onForget: async (deleteItems) => {
          await forget(deleteItems);
          location.hash = "#/sources";
        },
        onCancel: () => {
          showActions();
          forgetBtn.focus?.();
        },
      });
      block.replaceChildren(question.root);
      question.focus();
    });
  } else {
    forgetBtn = confirmButton({
      label: t("Forget source"),
      confirmLabel: t("Confirm forget"),
      status,
      setBusy,
      onConfirm: () => forget(false),
      after: "#/sources",
    });
  }
  const showActions = () => block.replaceChildren(
    el("div", { class: "inline-actions" }, ...[checkBtn, updateBtn, forgetBtn].filter(Boolean)),
    status,
  );
  showActions();
  return block;
}

function itemsSection(source) {
  const items = source.items || [];
  const content = items.length === 0
    ? el("p", { class: "hint" }, t("No items tracked by this source."))
    : el("div", { class: "source-items-box" },
      el("div", { class: "rows" }, items.map((item) => {
        const removed = item.present === false;
        const kindLabel = Object.hasOwn(ITEM_KIND_LABELS, item.kind) ? ITEM_KIND_LABELS[item.kind] : item.kind;
        const row = listRow({
          title: item.name,
          titleMono: true,
          href: itemHref(item),
          meta: [
            item.modified ? statusChip({ tone: "warning", label: t("edited locally") }) : null,
            removed ? el("span", { class: "chip source-item-removed" }, t("removed")) : null,
            kindLabel ? el("span", { class: "chip" }, kindLabel) : null,
          ],
        });
        if (removed) row.classList.add("source-item-muted");
        return row;
      })));
  return formSection({ title: t("Items"), fields: content });
}

/** 1 件の MCP 下書きカード (Sources 詳細・MCPs ページの有効化フロー共用)。 */
export function draftCard(source, draft, { onDraftEnabled, onDraftDiscarded }) {
  const status = errorLine();
  const summary = mcpServerSummary(draft.server);
  const warnings = Array.isArray(draft.warnings) ? draft.warnings : [];
  const nameInput = textInput(draft.name, {
    "aria-label": t`Enable ${draft.name} as`,
    "data-source-draft-input": draft.name,
  });
  const enableBtn = el("button", { class: "btn btn-primary btn-sm", type: "button" }, t("Enable"));
  let discardBtn = null;

  const setBusy = (busy) => {
    enableBtn.disabled = busy;
    nameInput.disabled = busy;
    if (discardBtn) discardBtn.disabled = busy;
  };

  enableBtn.addEventListener("click", async () => {
    if (enableBtn.disabled) return;
    status.textContent = "";
    const check = validateName(nameInput.value, true);
    if (check.error) {
      status.textContent = check.error;
      return;
    }
    setBusy(true);
    try {
      const result = await api.enableMcpDraft(source.id, draft.name, check.name);
      await onDraftEnabled?.(draft.name, result?.name || check.name);
    } catch (error) {
      status.textContent = error?.message || String(error);
      setBusy(false);
    }
  });

  discardBtn = confirmButton({
    label: t("Discard"),
    confirmLabel: t("Confirm discard"),
    className: "btn btn-sm btn-quiet-danger",
    status,
    setBusy,
    onConfirm: async () => {
      await api.discardMcpDraft(source.id, draft.name);
      await onDraftDiscarded?.(draft.name);
    },
  });

  return el("div", { class: "source-draft" },
    el("div", { class: "source-draft-head" },
      el("span", { class: "item-name mono" }, draft.name),
      draft.server?.type ? el("span", { class: "chip" }, draft.server.type) : null),
    summary ? el("p", { class: "source-draft-summary mono small" }, summary) : null,
    warnings.length
      ? el("ul", { class: "source-draft-warnings small" }, warnings.map((text) => el("li", {}, text)))
      : null,
    el("div", { class: "source-draft-controls" },
      field(t("Enable as"), nameInput),
      el("div", { class: "source-draft-buttons" }, enableBtn, discardBtn)),
    status);
}

function draftsSection(source, callbacks) {
  const drafts = source.drafts || [];
  if (!drafts.length) return null;
  return formSection({
    title: t("Draft MCP servers"),
    description: DRAFTS_DESC,
    fields: el("div", { class: "source-drafts" }, drafts.map((draft) => draftCard(source, draft, callbacks))),
  });
}

/** 取り込み元詳細の side peek ボディを組み立てる。 */
export function sourceDetailBody(source, callbacks = {}) {
  const { noticeText = null } = callbacks;
  return el("div", { class: "source-detail" },
    noticeText ? notice(noticeText, { tone: "info" }) : null,
    metadataBlock(source),
    actionsBlock(source, callbacks),
    inspectionSection(source, callbacks),
    itemsSection(source),
    draftsSection(source, callbacks));
}
