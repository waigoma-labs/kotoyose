// Prompts: instruction documents that aliases add to the system prompt. Managed by default; linked ones read a file.

import { api } from "../../core/api.js";
import { t } from "../../core/i18n.js";
import { libraryPage } from "../library-shared/index.js";

export async function renderPrompts(main, context) {
  return libraryPage(main, context, {
    kind: "prompts",
    title: t("Prompts"),
    subtitle: t("Instructions that aliases add to the system prompt."),
    newLabel: t("New prompt"),
    singular: t("prompt"),
    emptyText: t("No prompts yet."),
    put: api.putPrompt,
    tagKind: "prompt",
    remove: api.deletePrompt,
    namePlaceholder: t("e.g. reviewer"),
    contentPlaceholder: t("# Instructions\n\nWrite the prompt here."),
    managedHint: t("Stored by Kotoyose."),
    linkLabel: t("Link an existing file instead"),
    linkPlaceholder: "/path/to/prompt.md",
    linkHint: t("Kotoyose reads this file on every turn and leaves it where it is. Leave empty to store the prompt in Kotoyose."),
    linkedLabel: t("Linked file"),
    linkedNoun: t("file"),
    linkedHint: t("Saving the content writes to this file."),
    importHint: t("Copies the file into Kotoyose and removes the link. The file is kept."),
  });
}
