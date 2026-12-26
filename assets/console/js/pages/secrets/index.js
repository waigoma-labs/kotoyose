// Settings > Keys: the encrypted keys, and those that are still kept elsewhere.

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { pageHeader } from "../../components/page.js";
import { settingList, settingRow } from "../../components/setting-row.js";
import { loadingState } from "../../components/states.js";
import { openSecretPeek } from "./form.js";
import { collectFallbackUnmanaged } from "./model.js";
import { savedKeys, unprotectedKeys } from "./view.js";

function storeOff(failure) {
  const row = settingRow({
    title: "Keys cannot be saved here",
    description: "Set a password for the Console, and $CREDENTIALS_DIRECTORY/kotoyose-master or KOTOYOSE_MASTER_KEY_FILE (mode 0600).",
  });
  row.setError(failure.message);
  return row;
}

export async function renderSecrets(main, { title = "Keys", config, refresh }) {
  let keyId = null;
  const add = el("button", {
    class: "btn btn-primary", type: "button", disabled: true,
    onclick: () => openSecretPeek({ title: "Add a key", keyId, refresh }),
  }, "Add a key");
  const body = el("div", { class: "page-stack" }, settingList(loadingState()));
  main.append(pageHeader({
    title, subtitle: "API keys for AI services and tools. They are encrypted, and never shown again after saving.", actions: add,
  }), body);

  let data = null;
  let failure = null;
  try {
    data = await api.secrets();
  } catch (error) {
    failure = error;
  }
  if (!main.isConnected) return;
  keyId = data?.key_id || null;
  add.disabled = failure !== null;
  body.replaceChildren(...[
    failure ? settingList([storeOff(failure)]) : savedKeys(data?.secrets || [], { keyId, refresh }),
    unprotectedKeys(data?.unmanaged || collectFallbackUnmanaged(config), { disabled: failure !== null, keyId, refresh }),
  ].filter(Boolean));
}
