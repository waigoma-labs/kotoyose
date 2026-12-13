// Imports: the "Import a file or folder" section of the host card.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { field, selectInput, textInput } from "../../components/form.js";
import { pathField } from "../../components/path-picker.js";
import { byToolText } from "./collect-model.js";
import { failure, resultSummary, turns } from "./result-view.js";

const SOURCES = { claude: "Claude Code", codex: "Codex", cursor: "Cursor", grok: "Grok" };

function describe(data, source) {
  const duplicates = Number(data?.duplicates) || 0;
  const skipped = duplicates > 0 ? ` ${duplicates} already imported.` : "";
  const tools = byToolText(data?.by_tool);
  return `Imported ${turns(data?.imported)} from ${SOURCES[source]}.${skipped}${tools ? ` ${tools}` : ""}`;
}

export function hostPathImportSection() {
  const source = selectInput("claude", Object.entries(SOURCES).map(([value, label]) => ({ value, label })), { "aria-label": "Source" });
  const path = textInput("", { required: true, "aria-label": "Path", placeholder: "~/.claude/projects/…" });
  const result = el("div", { class: "result-slot" });
  const submit = el("button", { class: "btn", type: "submit" }, "Run import");
  const form = el("form", { class: "form", onsubmit: async (event) => {
    event.preventDefault();
    if (submit.disabled) return;
    submit.disabled = true;
    result.replaceChildren();
    try {
      const data = await api.runImport({ path: path.value.trim(), source_kind: source.value });
      result.replaceChildren(resultSummary(data, (body) => describe(body, source.value)),
        el("a", { class: "small", href: "#/executions" }, "Open Executions"));
    } catch (error) {
      result.replaceChildren(failure(error.status === 409 ? "Another collection is already running." : error.message));
    } finally {
      submit.disabled = false;
    }
  } },
  field("Source", source),
  pathField("Path", path, {
    hint: el("span", { class: "hint" },
      "A session file, or a folder to import every session in it. Allowed: ~/.claude, ~/.codex, ~/.cursor/chats, ~/.grok/sessions, ~/.local/share/kotoyose, and folders in KOTOYOSE_IMPORT_ROOTS."),
  }),
  el("div", { class: "form-actions" }, result, submit));
  return el("section", { class: "import-section", "aria-label": "Import a file or folder" },
    el("h3", { class: "import-section-title" }, "Import a file or folder"),
    form);
}
