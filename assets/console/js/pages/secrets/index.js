// Settings > Secrets: the encrypted secrets, and those that are still kept elsewhere.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { pageHeader } from "../../components/page.js";
import { settingList, settingRow } from "../../components/setting-row.js";
import { loadTagsByName } from "../../components/tags-field.js";
import { loadingState } from "../../components/states.js";
import { openSecretPeek } from "./form.js";
import { collectFallbackUnmanaged, tagSuggestions } from "./model.js";
import { savedSecrets, unprotectedSecrets } from "./view.js";

function storeOff(failure) {
  const row = settingRow({
    title: "Secrets cannot be saved here",
    description: "Set a password for the Console, and $CREDENTIALS_DIRECTORY/kotoyose-master or KOTOYOSE_MASTER_KEY_FILE (mode 0600).",
  });
  row.setError(failure.message);
  return row;
}

export async function renderSecrets(main, { title = "Secrets", config, refresh }) {
  const context = { keyId: null, tags: { byName: {}, error: null }, suggestions: [], refresh };
  const add = el("button", {
    class: "btn btn-primary", type: "button", disabled: true,
    onclick: () => openSecretPeek({ title: "Add a secret", ...context }),
  }, "Add a secret");
  const body = el("div", { class: "page-stack" }, settingList(loadingState()));
  main.append(pageHeader({
    title, subtitle: "API keys, tokens and passwords. They are encrypted, and never shown again after saving.", actions: add,
  }), body);

  let data = null;
  let failure = null;
  const tags = loadTagsByName("secret");
  try {
    data = await api.secrets();
  } catch (error) {
    failure = error;
  }
  context.tags = await tags;
  if (!main.isConnected) return;
  context.keyId = data?.key_id || null;
  context.suggestions = tagSuggestions(context.tags.byName);
  add.disabled = failure !== null;
  body.replaceChildren(...[
    failure ? settingList([storeOff(failure)]) : savedSecrets(data?.secrets || [], context),
    unprotectedSecrets(data?.unmanaged || collectFallbackUnmanaged(config), { disabled: failure !== null, ...context }),
  ].filter(Boolean));
}
