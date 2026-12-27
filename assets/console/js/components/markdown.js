// Zero-dependency, DOM-only Markdown renderer for Chat messages.
// Never uses innerHTML; every string enters as a text node and only http(s) links are clickable.
// A `file:` link is never an href: with an `onFileLink` hook it becomes a button-like link that calls the hook,
// without one only its label shows. `fileImage` and `fileCard` hooks may draw a file in place (pages/chat/reply-files.js).
// An image on the web is never loaded by itself (that would tell its server the reply was read): it stays a link.

import { el } from "../core/dom.js";
import { t } from "../core/i18n.js";
import { parseFileUrl } from "./file-link.js";

function safeUrl(raw) {
  const value = String(raw || "").trim();
  if (!/^https?:\/\/\S+$/i.test(value)) return null;
  try {
    const parsed = new URL(value);
    return parsed.protocol === "http:" || parsed.protocol === "https:" ? parsed.href : null;
  } catch {
    return null;
  }
}

/** The index of the `)` that closes a link target starting at `from`; parentheses inside the target must balance. */
function findClosingParen(source, from) {
  let depth = 0;
  for (let i = from; i < source.length; i += 1) {
    if (source[i] === "(") depth += 1;
    else if (source[i] === ")") {
      if (depth === 0) return i;
      depth -= 1;
    }
  }
  return -1;
}

/** `[label](target)` starting at `from`, with the index after it; null when there is none. */
function linkAt(source, from) {
  if (source[from] !== "[") return null;
  const closeBracket = source.indexOf("]", from + 1);
  if (closeBracket < 0 || source[closeBracket + 1] !== "(") return null;
  const closeParen = findClosingParen(source, closeBracket + 2);
  if (closeParen <= closeBracket + 2) return null;
  return { label: source.slice(from + 1, closeBracket), target: source.slice(closeBracket + 2, closeParen), end: closeParen + 1 };
}

const isFileTarget = (target) => /^\s*file:/i.test(target);

function webLink(href, label) {
  return el("a", { class: "md-link", href, target: "_blank", rel: "noopener noreferrer" }, label);
}

/** The card of a line that is one file link and nothing else; null when it is not, or when the hook declines. */
function lineCard(line, options, context) {
  if (typeof options.fileCard !== "function") return null;
  const source = line.trim();
  const link = linkAt(source, 0);
  if (!link?.label || link.end !== source.length || !isFileTarget(link.target)) return null;
  const ref = parseFileUrl(link.target);
  return ref ? options.fileCard(ref, link.label, context) : null;
}

function renderInline(text, options = {}) {
  const nodes = [];
  const source = String(text || "");
  let i = 0;
  let plain = "";

  const flushPlain = () => {
    if (plain) {
      nodes.push(document.createTextNode(plain));
      plain = "";
    }
  };

  while (i < source.length) {
    // Inline code: `...`
    if (source[i] === "`") {
      const end = source.indexOf("`", i + 1);
      if (end > i + 1) {
        flushPlain();
        nodes.push(el("code", { class: "md-inline-code" }, source.slice(i + 1, end)));
        i = end + 1;
        continue;
      }
    }

    // Image: ![alt](url)
    const image = source[i] === "!" ? linkAt(source, i + 1) : null;
    if (image) {
      const ref = isFileTarget(image.target) ? parseFileUrl(image.target) : null;
      const href = safeUrl(image.target);
      if (ref || href) {
        flushPlain();
        if (ref && typeof options.fileImage === "function") nodes.push(options.fileImage(ref, image.label));
        else if (ref) nodes.push(fileLink(ref, image.label || ref.path, options.onFileLink));
        else nodes.push(webLink(href, image.label || href));
        i = image.end;
        continue;
      }
    }

    // Link: [label](url)
    const link = linkAt(source, i);
    if (link?.label) {
      const href = safeUrl(link.target);
      if (isFileTarget(link.target) || href) {
        flushPlain();
        const label = renderInline(link.label, options);
        nodes.push(href ? webLink(href, label) : fileLink(parseFileUrl(link.target), label, options.onFileLink));
        i = link.end;
        continue;
      }
    }

    // Bold: **text** or __text__
    if ((source.startsWith("**", i) || source.startsWith("__", i))) {
      const delim = source.slice(i, i + 2);
      const end = source.indexOf(delim, i + 2);
      if (end > i + 2) {
        flushPlain();
        nodes.push(el("strong", {}, renderInline(source.slice(i + 2, end), options)));
        i = end + 2;
        continue;
      }
    }

    // Strikethrough: ~~text~~
    if (source.startsWith("~~", i)) {
      const end = source.indexOf("~~", i + 2);
      if (end > i + 2) {
        flushPlain();
        nodes.push(el("del", {}, renderInline(source.slice(i + 2, end), options)));
        i = end + 2;
        continue;
      }
    }

    // Italic: *text* (avoid matching list bullets or stray spaces)
    if (source[i] === "*" && source[i + 1] && source[i + 1] !== " " && source[i + 1] !== "*") {
      const end = source.indexOf("*", i + 1);
      if (end > i + 1 && source[end - 1] !== " ") {
        flushPlain();
        nodes.push(el("em", {}, renderInline(source.slice(i + 1, end), options)));
        i = end + 1;
        continue;
      }
    }

    plain += source[i];
    i += 1;
  }

  flushPlain();
  return nodes;
}

/** A `file:` link: a clickable link when the hook exists and the URL parsed, else just its label (path as the hover title). */
function fileLink(ref, label, onFileLink) {
  if (!ref) return el("span", { class: "md-file-text" }, label);
  if (typeof onFileLink !== "function") return el("span", { class: "md-file-text", title: ref.path }, label);
  return el("a", {
    class: "md-link md-file-link",
    href: "#",
    title: ref.path,
    onclick: (event) => {
      event.preventDefault?.();
      onFileLink(ref, event);
    },
  }, label);
}

function splitTableCells(line) {
  const trimmed = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  return trimmed.split("|").map((cell) => cell.trim());
}

function isTableSeparator(line) {
  const trimmed = line.trim();
  if (!trimmed.includes("|")) return false;
  const cells = splitTableCells(trimmed);
  return cells.length > 0 && cells.every((cell) => /^:?-{3,}:?$/.test(cell));
}

function codeBlock(code, lang) {
  const copyBtn = el("button", { type: "button", class: "btn btn-sm md-copy-btn" }, t("Copy"));
  copyBtn.addEventListener("click", async () => {
    try {
      if (globalThis.navigator?.clipboard?.writeText) {
        await globalThis.navigator.clipboard.writeText(code);
        copyBtn.textContent = t("Copied");
        setTimeout(() => { copyBtn.textContent = t("Copy"); }, 1400);
      }
    } catch {
      copyBtn.textContent = t("Failed");
      setTimeout(() => { copyBtn.textContent = t("Copy"); }, 1400);
    }
  });
  return el("div", { class: "md-code" },
    el("div", { class: "md-code-head" },
      el("span", { class: "mono small muted" }, lang || "text"),
      copyBtn),
    el("pre", { class: "md-pre" }, el("code", { class: "mono" }, code)));
}

function isBlockStart(lines, idx) {
  const line = lines[idx];
  if (/^\s*$/.test(line)) return true;
  if (/^(`{3,}|~{3,})/.test(line.trim())) return true;
  if (/^#{1,6}\s+/.test(line)) return true;
  if (/^(\*{3,}|-{3,}|_{3,})\s*$/.test(line.trim())) return true;
  if (/^>\s?/.test(line)) return true;
  if (/^\s*[-*+]\s+/.test(line)) return true;
  if (/^\s*\d+\.\s+/.test(line)) return true;
  if (line.includes("|") && idx + 1 < lines.length && isTableSeparator(lines[idx + 1])) return true;
  return false;
}

function listItem(item, options) {
  return el("li", {}, lineCard(item, options, { inList: true }) ?? renderInline(item, options));
}

function parseBlocks(text, options = {}) {
  const lines = String(text || "").replace(/\r\n?/g, "\n").split("\n");
  const blocks = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];

    // Blank line
    if (/^\s*$/.test(line)) {
      i += 1;
      continue;
    }

    // Fenced code block (supports unclosed fences mid-stream)
    const fenceMatch = line.trim().match(/^(`{3,}|~{3,})(.*)$/);
    if (fenceMatch) {
      const marker = fenceMatch[1][0];
      const len = fenceMatch[1].length;
      const lang = fenceMatch[2].trim().split(/\s+/)[0] || "";
      const codeLines = [];
      i += 1;
      while (i < lines.length) {
        const close = lines[i].trim();
        if (close.startsWith(marker.repeat(len)) && close.replaceAll(marker, "") === "") {
          i += 1;
          break;
        }
        codeLines.push(lines[i]);
        i += 1;
      }
      blocks.push(codeBlock(codeLines.join("\n"), lang));
      continue;
    }

    // Heading
    const headingMatch = line.match(/^(#{1,6})\s+(.*)$/);
    if (headingMatch) {
      const level = Math.min(6, Math.max(3, headingMatch[1].length + 2));
      blocks.push(el(`h${level}`, { class: `md-h md-h${headingMatch[1].length}` }, renderInline(headingMatch[2].trim(), options)));
      i += 1;
      continue;
    }

    // Horizontal rule
    if (/^(\*{3,}|-{3,}|_{3,})\s*$/.test(line.trim())) {
      blocks.push(el("hr", { class: "md-hr" }));
      i += 1;
      continue;
    }

    // Blockquote
    if (/^>\s?/.test(line)) {
      const quoteLines = [];
      while (i < lines.length && /^>\s?/.test(lines[i])) {
        quoteLines.push(lines[i].replace(/^>\s?/, ""));
        i += 1;
      }
      blocks.push(el("blockquote", { class: "md-quote" }, parseBlocks(quoteLines.join("\n"), options)));
      continue;
    }

    // GFM Table
    if (line.includes("|") && i + 1 < lines.length && isTableSeparator(lines[i + 1])) {
      const headers = splitTableCells(line);
      i += 2;
      const bodyRows = [];
      while (i < lines.length && lines[i].includes("|") && !/^\s*$/.test(lines[i])) {
        bodyRows.push(splitTableCells(lines[i]));
        i += 1;
      }
      blocks.push(el("div", { class: "md-table-wrap" },
        el("table", { class: "md-table" },
          el("thead", {}, el("tr", {}, headers.map((cell) => el("th", {}, renderInline(cell, options))))),
          el("tbody", {}, bodyRows.map((row) =>
            el("tr", {}, headers.map((_, col) => el("td", {}, renderInline(row[col] ?? "", options)))))))));
      continue;
    }

    // Unordered list
    if (/^\s*[-*+]\s+/.test(line)) {
      const items = [];
      while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i])) {
        items.push(lines[i].replace(/^\s*[-*+]\s+/, ""));
        i += 1;
      }
      blocks.push(el("ul", { class: "md-list" }, items.map((item) => listItem(item, options))));
      continue;
    }

    // Ordered list
    if (/^\s*\d+\.\s+/.test(line)) {
      const items = [];
      while (i < lines.length && /^\s*\d+\.\s+/.test(lines[i])) {
        items.push(lines[i].replace(/^\s*\d+\.\s+/, ""));
        i += 1;
      }
      blocks.push(el("ol", { class: "md-list" }, items.map((item) => listItem(item, options))));
      continue;
    }

    // Paragraph
    const paraLines = [];
    while (i < lines.length && !isBlockStart(lines, i)) {
      paraLines.push(lines[i]);
      i += 1;
    }
    if (!paraLines.length) {
      paraLines.push(lines[i]);
      i += 1;
    }
    const content = [];
    paraLines.forEach((pLine, idx) => {
      if (idx > 0) content.push(el("br"));
      const card = lineCard(pLine, options);
      if (card) content.push(card);
      else content.push(...renderInline(pLine, options));
    });
    blocks.push(el("p", { class: "md-p" }, content));
  }

  return blocks;
}

/**
 * Render markdown string into a container node without innerHTML.
 * `options.onFileLink(ref, event)` runs when a `file:` link is clicked (`ref` is `{ path, line }`, see file-link.js).
 * `options.fileImage(ref, alt)` returns the node of a `file:` image, and `options.fileCard(ref, label, { inList })` the
 * node of a file link that is alone on its line (or null to keep the link). Without them both are plain links.
 */
export function renderMarkdown(text, options = {}) {
  return el("div", { class: "md-body" }, parseBlocks(text, options ?? {}));
}
