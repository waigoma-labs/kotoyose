import assert from "node:assert/strict";
import { test } from "node:test";
import { composeOutgoingContent } from "./attachments.js";
import { splitAttachedFiles, storedUserImages, userMessageParts } from "./message-attachments.js";

const PNG = "data:image/png;base64,AAAA";

test("storedUserImages reads the last user message and skips non-image data URLs", () => {
  const turn = {
    metadata: {
      messages: [
        { role: "user", content: [{ type: "image_url", image_url: { url: "data:image/gif;base64,OLD" } }] },
        { role: "assistant", content: "ok" },
        {
          role: "user",
          content: [
            { type: "text", text: "look" },
            { type: "image_url", image_url: { url: PNG } },
            { type: "image_url", image_url: { url: "https://example.invalid/x.png" } },
          ],
        },
      ],
    },
  };
  const { images, total } = storedUserImages(turn);
  assert.equal(total, 2);
  assert.deepEqual(images, [{ kind: "image", name: "Image 1", dataUrl: PNG }]);
  assert.deepEqual(storedUserImages({}), { images: [], total: 0 });
  assert.deepEqual(storedUserImages({ metadata: { messages: [{ role: "user", content: "text" }] } }), { images: [], total: 0 });
});

test("splitAttachedFiles removes the blocks composeOutgoingContent writes and lists their names", () => {
  const content = composeOutgoingContent("Please review.", [
    { kind: "text", name: "notes.txt", text: "line one\nline two" },
    { kind: "text", name: 'odd"name.md', text: "body" },
  ]);
  assert.deepEqual(splitAttachedFiles(content), { text: "Please review.", files: ["notes.txt", "odd'name.md"] });
  assert.deepEqual(splitAttachedFiles("plain"), { text: "plain", files: [] });
  assert.deepEqual(splitAttachedFiles(undefined), { text: "", files: [] });
  const onlyFile = composeOutgoingContent("", [{ kind: "text", name: "a.txt", text: "x" }]);
  assert.deepEqual(splitAttachedFiles(onlyFile), { text: "", files: ["a.txt"] });
});

test("userMessageParts uses live attachments, else derives images and files from the stored turn", () => {
  const live = userMessageParts({
    attachments: [
      { kind: "image", name: "shot.png", dataUrl: PNG },
      { kind: "text", name: "notes.txt", text: "x" },
    ],
  }, "Look");
  assert.deepEqual(live, { text: "Look", images: [{ name: "shot.png", dataUrl: PNG }], files: ["notes.txt"] });

  const prompt = composeOutgoingContent("Question", [{ kind: "text", name: "a.txt", text: "body" }]);
  const stored = userMessageParts({
    metadata: { messages: [{ role: "user", content: [{ type: "text", text: prompt }, { type: "image_url", image_url: { url: PNG } }] }] },
  }, prompt);
  assert.deepEqual(stored, { text: "Question", images: [{ name: "Image 1", dataUrl: PNG }], files: ["a.txt"] });
});
