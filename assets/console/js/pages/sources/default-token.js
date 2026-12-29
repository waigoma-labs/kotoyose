// Sources 一覧の「既定の GitHub トークン」行: Secret を選ぶと即保存する。

import { api } from "../../core/api.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
import { selectInput, setSelectChoices } from "../../components/form.js";
import { errorLine } from "../../components/states.js";
import { secretChoices } from "./add-flow-fields.js";
import { defaultTokenState, DEFAULT_TOKEN_NONE_LABEL, secretNamesFrom } from "./model.js";

const MISSING_TEXT = t("Secret not found — requests run without a token");
const HINT = t("Used for GitHub sources that don't set their own token.");
const SAVED_MS = 3000;

/** 設定行を作る。設定そのものを読めなかったときは行ごと表示しない (一覧の邪魔をしない)。 */
export function createDefaultTokenRow({ isActive = () => true } = {}) {
  const root = el("div", { class: "default-token", hidden: true });
  const error = errorLine();
  let names = [];
  let current = "";
  let savedTimer = null;

  const select = selectInput("", secretChoices([], DEFAULT_TOKEN_NONE_LABEL), { id: "default-github-token", disabled: true });
  // 常に存在する aria-live 領域。警告と "Saved." は中身だけ差し替える。
  const status = el("span", { class: "default-token-status small", role: "status" });

  const draw = ({ secret, missing }, savedText = "") => {
    current = secret;
    // 保存済みの名前が Secret 一覧にない (削除済み) ときも、選択肢に残して値を保つ。
    const offered = secret && !names.includes(secret) ? [...names, secret] : names;
    setSelectChoices(select, secretChoices(offered, DEFAULT_TOKEN_NONE_LABEL));
    select.value = secret;
    status.classList.toggle("is-warning", missing);
    status.textContent = missing ? MISSING_TEXT : savedText;
    clearTimeout(savedTimer);
    if (savedText && !missing) {
      savedTimer = setTimeout(() => { if (status.textContent === savedText) status.textContent = ""; }, SAVED_MS);
    }
  };

  select.addEventListener("change", async () => {
    const next = select.value;
    select.disabled = true;
    error.textContent = "";
    status.textContent = "";
    try {
      const result = await api.saveSourcesGithubToken(next);
      if (!isActive()) return;
      draw(defaultTokenState(result), t("Saved."));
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
      el("label", { class: "field-label", for: "default-github-token" }, t("Default GitHub token")),
      select, status),
    el("p", { class: "hint" }, HINT),
    error,
  );

  (async () => {
    const [setting, secrets] = await Promise.allSettled([api.sourcesGithubToken(), api.secrets()]);
    if (!isActive() || setting.status !== "fulfilled") return;
    names = secrets.status === "fulfilled" ? secretNamesFrom(secrets.value) : [];
    draw(defaultTokenState(setting.value));
    select.disabled = false;
    root.hidden = false;
  })();

  return root;
}
