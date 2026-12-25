// Closes large pull requests from first-time contributors that have no open issue labeled `accepted` (CONTRIBUTING.md),
// and reopens them once the description names one. It reads only the pull request's metadata, never its code.

import { pathToFileURL } from "node:url";

export const ACCEPTED = "accepted";
export const GATED = "needs-accepted-issue";
const TRUSTED = new Set(["admin", "maintain", "write"]);
// Up to this size a pull request needs no issue.
export const SMALL = Object.freeze({ files: 10, lines: 300 });
const MAX_ISSUES = 10;

export const COMMENT = `Pull request をありがとうございます。${SMALL.files} ファイルか ${SMALL.lines} 行を超える変更は、先に Issue で相談してもらっています。\`${ACCEPTED}\` ラベルの付いた Issue が見つからなかったので、いったん閉じました。

Issue を立てる (または既存のものを探す) → ラベルが付くのを待つ → この説明欄に \`Fixes #<番号>\` を書く、の順で進めると、自動で開き直します。小さく分けた Pull request なら、Issue は要りません。詳しくは [CONTRIBUTING.md](../blob/HEAD/CONTRIBUTING.md) にあります。

Thanks for the pull request. We ask to discuss changes over ${SMALL.files} files or ${SMALL.lines} lines in an issue first, and this one names no open issue labeled \`${ACCEPTED}\`, so it is closed for now. Open or find an issue, wait for the label, then put \`Fixes #<number>\` in this description, and it reopens by itself. Smaller pull requests need no issue. See [CONTRIBUTING.en.md](../blob/HEAD/CONTRIBUTING.en.md).`;

/** The issue numbers a description says it closes. HTML comments (the template's hints) do not count. */
export function closingIssues(body) {
  const text = String(body ?? "").replace(/<!--[\s\S]*?-->/g, "");
  const found = [...text.matchAll(/\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?):?\s+#(\d+)\b/gi)].map((match) => Number(match[1]));
  return [...new Set(found)].slice(0, MAX_ISSUES);
}

/** Whether the change is small enough to review without having agreed on it first. */
export function isSmall({ changed_files: files, additions, deletions }) {
  return files <= SMALL.files && additions + deletions <= SMALL.lines;
}

/** "close", "reopen" or null (leave it as it is). `issues` are the named issues as the REST API returns them. */
export function decide({ pull, permission, issues }) {
  const labels = (item) => (item.labels ?? []).map((label) => label.name);
  // GitHub calls someone a contributor once a commit of theirs is in the repository.
  const passes = TRUSTED.has(permission) || pull.author_association === "CONTRIBUTOR" || isSmall(pull) || labels(pull).includes(ACCEPTED)
    || issues.some((issue) => !issue.pull_request && issue.state === "open" && labels(issue).includes(ACCEPTED));
  if (pull.state === "open") return passes ? null : "close";
  // Only what this gate closed comes back: a maintainer's decision to close stands.
  return passes && !pull.merged && labels(pull).includes(GATED) ? "reopen" : null;
}

async function main() {
  const { GITHUB_TOKEN, GITHUB_REPOSITORY, PULL_NUMBER } = process.env;
  const call = async (method, path, body, missing) => {
    const response = await fetch(`https://api.github.com/repos/${GITHUB_REPOSITORY}/${path}`, {
      method,
      headers: { Authorization: `Bearer ${GITHUB_TOKEN}`, Accept: "application/vnd.github+json" },
      body: body && JSON.stringify(body),
    });
    if (response.status === 404 && missing !== undefined) return missing;
    if (!response.ok) throw new Error(`${method} ${path}: ${response.status}`);
    return response.status === 204 ? null : response.json();
  };
  const pull = await call("GET", `pulls/${PULL_NUMBER}`);
  const author = encodeURIComponent(pull.user?.login ?? "ghost");
  const { permission } = await call("GET", `collaborators/${author}/permission`, undefined, { permission: "none" });
  const named = await Promise.all(closingIssues(pull.body).map((number) => call("GET", `issues/${number}`, undefined, null)));
  const action = decide({ pull, permission, issues: named.filter(Boolean) });
  console.log(`pull request ${PULL_NUMBER}: ${action ?? "nothing to do"}`);
  if (action === "close") {
    // The label goes first: without it, a pull request closed here could not come back.
    await call("POST", `issues/${PULL_NUMBER}/labels`, { labels: [GATED] });
    await call("POST", `issues/${PULL_NUMBER}/comments`, { body: COMMENT });
    await call("PATCH", `pulls/${PULL_NUMBER}`, { state: "closed" });
  } else if (action === "reopen") {
    await call("PATCH", `pulls/${PULL_NUMBER}`, { state: "open" });
    await call("DELETE", `issues/${PULL_NUMBER}/labels/${GATED}`, undefined, null);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main();
