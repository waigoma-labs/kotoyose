// Imports: the "Import a file or folder" section of the host card.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { field, selectInput, textInput } from "../../components/form.js";
import { pathField } from "../../components/path-picker.js";
import { byToolText } from "./collect-model.js";
import { failure, resultSummary, turns } from "./result-view.js";

const SOURCES = { claude: "Claude Code", codex: "Codex", cursor: "Cursor", grok: "Grok" };

function describe(data, source) {
  const duplicates = Number(data?.duplicates) || 0;
  const skipped = duplicates > 0 ? t` ${duplicates} already imported.` : "";
  const tools = byToolText(data?.by_tool);
  return t`Imported ${turns(data?.imported)} from ${SOURCES[source]}.${skipped}${tools ? ` ${tools}` : ""}`;
}

export function hostPathImportSection() {
  const source = selectInput("claude", Object.entries(SOURCES).map(([value, label]) => ({ value, label })), { "aria-label": t("Import from") });
  const path = textInput("", { required: true, "aria-label": t("Path"), placeholder: "~/.claude/projects/…" });
  const result = el("div", { class: "result-slot" });
  const submit = el("button", { class: "btn", type: "submit" }, t("Run import"));
  const form = el("form", { class: "form", onsubmit: async (event) => {
    event.preventDefault();
    if (submit.disabled) return;
    submit.disabled = true;
    result.replaceChildren();
    try {
      const data = await api.runImport({ path: path.value.trim(), source_kind: source.value });
      result.replaceChildren(resultSummary(data, (body) => describe(body, source.value)),
        el("a", { class: "small", href: "#/executions" }, t("Open Executions")));
    } catch (error) {
      result.replaceChildren(failure(error.status === 409 ? t("Another collection is already running.") : error.message));
    } finally {
      submit.disabled = false;
    }
  } },
  field(t("Import from"), source),
  pathField(t("Path"), path, {
    hint: el("span", { class: "hint" },
      t("A session file, or a folder to import every session in it. Allowed: ~/.claude, ~/.codex, ~/.cursor/chats, ~/.grok/sessions, ~/.local/share/kotoyose, and folders in KOTOYOSE_IMPORT_ROOTS.")),
  }),
  el("div", { class: "form-actions" }, result, submit));
  return el("section", { class: "import-section", "aria-label": t("Import a file or folder") },
    el("h3", { class: "import-section-title" }, t("Import a file or folder")),
    form);
}
