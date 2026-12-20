import assert from "node:assert/strict";
import { test } from "node:test";
import { parseFileUrl } from "./file-link.js";

test("a plain file URL gives its path and no line", () => {
  assert.deepEqual(parseFileUrl("file:///srv/p/a.rs"), { path: "/srv/p/a.rs", line: null });
});

test("percent escapes are decoded", () => {
  assert.deepEqual(parseFileUrl("file:///srv/my%20proj/a%23b.rs"), { path: "/srv/my proj/a#b.rs", line: null });
});

test("a Windows drive path loses the leading slash", () => {
  assert.deepEqual(parseFileUrl("file:///C:/x/y.txt"), { path: "C:/x/y.txt", line: null });
});

test("localhost is the same machine; any other host is refused", () => {
  assert.deepEqual(parseFileUrl("file://localhost/srv/a"), { path: "/srv/a", line: null });
  assert.equal(parseFileUrl("file://example.test/srv/a"), null);
});

test("#L12 and #L12-L20 give the first line", () => {
  assert.deepEqual(parseFileUrl("file:///srv/a.rs#L12"), { path: "/srv/a.rs", line: 12 });
  assert.deepEqual(parseFileUrl("file:///srv/a.rs#L12-L20"), { path: "/srv/a.rs", line: 12 });
  assert.deepEqual(parseFileUrl("file:///srv/a.rs#L0"), { path: "/srv/a.rs", line: null });
  assert.deepEqual(parseFileUrl("file:///srv/a.rs#top"), { path: "/srv/a.rs", line: null });
});

test("a :12 suffix stays part of the path", () => {
  assert.deepEqual(parseFileUrl("file:///srv/a.rs:12"), { path: "/srv/a.rs:12", line: null });
});

test("anything else is not a file link", () => {
  for (const raw of ["", null, undefined, "https://example.com/a", "javascript:alert(1)", "file:", "file:///", "file:///a%ZZ",
    "file:///a b", "/srv/a.rs", "file:///a%00b"]) {
    assert.equal(parseFileUrl(raw), null, String(raw));
  }
});
