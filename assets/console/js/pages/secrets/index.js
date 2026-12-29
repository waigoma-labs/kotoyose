// Settings > Secrets: the encrypted secrets, and those that are still kept elsewhere.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { pageHeader } from "../../components/page.js";
import { settingList, settingRow } from "../../components/setting-row.js";
import { loadTagsByName } from "../../components/tags-field.js";
import { loadingState } from "../../components/states.js";
import { passwordRow } from "../settings/password.js";
import { openSecretPeek } from "./form.js";
import { collectFallbackUnmanaged, tagSuggestions } from "./model.js";
import { savedSecrets, unprotectedSecrets } from "./view.js";

function storeOff(failure, password) {
  if (password?.available && !password.set) {
    return passwordRow({ title: t("Set a password to save secrets"), description: t("Then only you can use them."), open: true });
  }
  const row = settingRow({
    title: t("Secrets cannot be saved here"),
    description: t("Set a password for the Console, and $CREDENTIALS_DIRECTORY/kotoyose-master or KOTOYOSE_MASTER_KEY_FILE (mode 0600)."),
  });
  row.setError(failure.message);
  return row;
}

export async function renderSecrets(main, { title = t("Secrets"), config, refresh }) {
  const context = { tags: { byName: {}, error: null }, suggestions: [], refresh };
  const add = el("button", {
    class: "btn btn-primary", type: "button", disabled: true,
    onclick: () => openSecretPeek({ title: t("Add a secret"), ...context }),
  }, t("Add a secret"));
  const body = el("div", { class: "page-stack" }, settingList(loadingState()));
  main.append(pageHeader({
    title, subtitle: t("Encrypted. Values are never shown again."), actions: add,
  }), body);

  let data = null;
  let failure = null;
  const tags = loadTagsByName("secret");
  try {
    data = await api.secrets();
  } catch (error) {
    failure = error;
  }
  const password = failure ? await api.password().catch(() => null) : null;
  context.tags = await tags;
  if (!main.isConnected) return;
  context.suggestions = tagSuggestions(context.tags.byName);
  add.disabled = failure !== null;
  body.replaceChildren(...[
    failure ? settingList([storeOff(failure, password)]) : savedSecrets(data?.secrets || [], context),
    unprotectedSecrets(data?.unmanaged || collectFallbackUnmanaged(config), { disabled: failure !== null, ...context }),
  ].filter(Boolean));
}
