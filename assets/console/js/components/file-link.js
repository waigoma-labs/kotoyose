// Pure parser for the `file:` URLs in a reply's Markdown links. No DOM here; markdown.js builds the link from the result.

const WINDOWS_DRIVE = /^\/[A-Za-z]:(?:\/|$)/;

/**
 * `file:///srv/p/a.rs#L12` → `{ path: "/srv/p/a.rs", line: 12 }`; null when `raw` is not a readable local file URL.
 * Only an empty host or `localhost` is accepted. A fragment `#L12` or `#L12-L20` gives the first line; a `:12` suffix
 * on the path is not read (a path may contain colons).
 * @returns {{ path: string, line: number|null } | null}
 */
export function parseFileUrl(raw) {
  const value = String(raw ?? "").trim();
  if (!/^file:/i.test(value) || /\s/.test(value)) return null;
  let url;
  try {
    url = new URL(value);
  } catch {
    return null;
  }
  if (url.protocol !== "file:" || (url.hostname !== "" && url.hostname.toLowerCase() !== "localhost")) return null;
  let path;
  try {
    path = decodeURIComponent(url.pathname);
  } catch {
    return null;
  }
  if (WINDOWS_DRIVE.test(path)) path = path.slice(1);
  if (path === "" || path === "/" || path.includes("\0")) return null;
  const fragment = /^#L(\d+)(?:-L?\d+)?$/i.exec(url.hash);
  const line = fragment ? Number.parseInt(fragment[1], 10) : null;
  return { path, line: line && line > 0 ? line : null };
}
