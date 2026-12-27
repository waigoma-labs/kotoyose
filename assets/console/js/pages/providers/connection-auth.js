import { connectionLogin } from "./login-ui.js";
import { el } from "../../core/dom.js";
import { t } from "../../core/i18n.js";
export function cliConfigDirSection(conn) {
  const commands = { claude: "claude auth login", anthropic: "claude auth login", codex: "codex login", grok: "grok login", cursor: "agent login", antigravity: "agy login" };
  return el("div", { class: "sub-section" }, el("h3", {}, t("CLI login")),
    el("p", {}, t("Run on the connection's Host or Child, using its configured login home:")),
    el("code", { class: "mono" }, commands[conn.provider] || t`${conn.provider} login`),
    conn.config_dir ? el("p", { class: "small" }, t`Config directory: ${conn.config_dir}`) : null,
    el("p", { class: "hint" }, t("After signing in, use Check now or Check all.")));
}

/** widget と CLI の代替手順をまとめ、drawer 用の teardown と状態更新を返す。 */
export function connectionAuthSection(conn, onSuccess) {
  const login = connectionLogin(conn, onSuccess);
  return { node: el("div", { class: "sub-section" }, login.node, cliConfigDirSection(conn)), teardown: login.teardown, update: login.update };
}
