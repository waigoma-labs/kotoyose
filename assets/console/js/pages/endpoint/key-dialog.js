// Connect other apps: the one-time dialog that shows a new API key.

import { writeClipboard } from "../../core/clipboard.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { openingFocus } from "../../core/touch.js";
import { field, textInput } from "../../components/form.js";

/** Show `result.key` once; `onClose` runs after the dialog is dismissed. */
export function showCreatedKeyDialog(result, onClose) {
  const secretInput = textInput(result.key || "", { readonly: true, "aria-label": t("New key") });
  const copy = el("button", { class: "btn btn-primary", type: "button" }, t("Copy"));
  const close = el("button", { class: "btn", type: "button" }, t("Close"));

  const dialog = el("dialog", { class: "modal", "aria-labelledby": "new-key-title" },
    el("div", { class: "modal-body" },
      el("h2", { class: "card-title", id: "new-key-title" }, t("Your new key")),
      el("p", { class: "secondary" }, t("Copy it now and paste it into the app. It is not shown again.")),
      el("dl", { class: "kv" },
        el("dt", {}, t("Name")), el("dd", { class: "item-name" }, result.name || "—"),
        el("dt", {}, t("App")), el("dd", { class: "item-name" }, result.client || "—")),
      field(t("Key"), secretInput),
      el("div", { class: "modal-actions" }, copy, close)));

  copy.addEventListener("click", async () => {
    const copied = await writeClipboard(secretInput.value);
    if (!copied) secretInput.select();
    copy.textContent = copied ? t("Copied") : t("Select and copy");
  });
  close.addEventListener("click", () => dialog.close());
  dialog.addEventListener("close", () => {
    secretInput.value = "";
    dialog.remove();
    onClose();
  });

  document.body.append(dialog);
  dialog.showModal();
  const first = openingFocus(secretInput, copy);
  first.focus();
  if (first === secretInput) secretInput.select();
}
