// Sources 一覧の「既定の GitHub トークン」行: Secret を選ぶと即保存する。

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { selectInput } from "../../components/form.js";
import { errorLine } from "../../components/states.js";
import { defaultTokenChoices, defaultTokenState, secretNamesFrom } from "./model.js";

const MISSING_TEXT = "Secret not found — requests run without a token";
const HINT = "Used for GitHub sources that don't set their own token.";

/** 設定行を作る。取得に失敗したときは行ごと表示しない (一覧の邪魔をしない)。 */
export function createDefaultTokenRow({ isActive = () => true } = {}) {
  const root = el("div", { class: "default-token", hidden: true });
  const error = errorLine();
  let names = [];
  let current = "";

  const select = selectInput("", defaultTokenChoices([]), { id: "default-github-token", disabled: true });
  const warning = el("span", { class: "default-token-warning small", role: "status", hidden: true }, MISSING_TEXT);
  const saved = el("span", { class: "default-token-saved small muted", role: "status", hidden: true }, "Saved.");

  const draw = ({ secret, missing }) => {
    current = secret;
    select.replaceChildren(...defaultTokenChoices(names).map((choice) => el("option", { value: choice.value }, choice.label)));
    if (secret && !names.includes(secret)) select.prepend(el("option", { value: secret }, secret));
    select.value = secret;
    warning.hidden = !missing;
  };

  select.addEventListener("change", async () => {
    const next = select.value;
    select.disabled = true;
    error.textContent = "";
    saved.hidden = true;
    try {
      const result = await api.saveSourcesGithubToken(next);
      if (!isActive()) return;
      draw(defaultTokenState(result));
      saved.hidden = false;
    } catch (failure) {
      if (!isActive()) return;
      select.value = current;
      error.textContent = failure.message;
    } finally {
      select.disabled = false;
    }
  });

  root.append(
    el("div", { class: "default-token-line" },
      el("label", { class: "default-token-label", for: "default-github-token" }, "Default GitHub token"),
      select, warning, saved),
    el("p", { class: "hint" }, HINT),
    error,
  );

  (async () => {
    try {
      const [setting, secrets] = await Promise.all([api.sourcesGithubToken(), api.secrets()]);
      if (!isActive()) return;
      names = secretNamesFrom(secrets);
      draw(defaultTokenState(setting));
      select.disabled = false;
      root.hidden = false;
    } catch {
      /* 設定を読めなければ行を出さない。 */
    }
  })();

  return root;
}
