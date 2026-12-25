import assert from "node:assert/strict";
import { test } from "node:test";
import { installFakeDom } from "../../../../../tests/support/fake-dom.mjs";
import { closeImageLightbox } from "../../components/image-lightbox.js";
import { buildUserMessage } from "./user-message.js";

const PNG = "data:image/png;base64,AAAA";

test("image thumbnails sit above the bubble; file chips and the text stay inside it", () => {
  installFakeDom();
  const node = buildUserMessage({
    text: "What is this?",
    images: [{ name: "shot.png", dataUrl: PNG }, { name: "two.png", dataUrl: PNG }],
    files: ["notes.txt"],
  });
  const [thumbs, bubble] = node.children;
  assert.ok(thumbs.className.includes("chat-msg-thumbs"));
  assert.ok(bubble.className.includes("chat-msg-bubble"));
  assert.equal(bubble.all("img").length, 0, "no image inside the bubble");
  const [chips, text] = bubble.children;
  const images = thumbs.all("img");
  assert.equal(images.length, 2);
  assert.equal(images[0].getAttribute("src"), PNG);
  assert.equal(images[0].getAttribute("alt"), "shot.png");
  assert.equal(chips.textContent, "notes.txt");
  assert.equal(text.textContent, "What is this?");
  assert.equal(node.textContent.includes("shot.png"), false, "an image shows no name chip");
});

test("the fallback text shows only when the message carries nothing else", () => {
  installFakeDom();
  assert.equal(buildUserMessage({ text: "", images: [], files: [] }, { fallbackText: "Attachment" }).textContent, "Attachment");
  assert.equal(buildUserMessage({ text: "", images: [{ name: "a.png", dataUrl: PNG }], files: [] }, { fallbackText: "Attachment" }).textContent, "");
});

test("clicking a thumbnail opens the lightbox; Esc, the backdrop and Close dismiss it", async () => {
  const { document, body } = installFakeDom();
  const node = buildUserMessage({ text: "", images: [{ name: "shot.png", dataUrl: PNG }], files: [] });
  body.append(node);
  const thumb = node.all("button")[0];

  await thumb.fire("click");
  let overlay = body.children.find((child) => child.className.includes("image-lightbox"));
  assert.ok(overlay, "the overlay opens");
  assert.equal(overlay.all("img")[0].getAttribute("src"), PNG);
  assert.equal(overlay.getAttribute("aria-modal"), "true");

  await document.fire("keydown", { key: "Escape" });
  assert.equal(body.children.includes(overlay), false, "Esc closes");

  await thumb.fire("click");
  overlay = body.children.find((child) => child.className.includes("image-lightbox"));
  overlay.getBoundingClientRect = () => ({ left: 0, top: 0, width: 400, height: 300 });
  await overlay.all("img")[0].fire("click", { target: overlay.all("img")[0] });
  assert.ok(body.children.includes(overlay), "a click on the image zooms instead of closing");
  await overlay.fire("click", { target: overlay });
  assert.equal(body.children.includes(overlay), false, "a click outside the image closes");

  await thumb.fire("click");
  overlay = body.children.find((child) => child.className.includes("image-lightbox"));
  await overlay.all("button")[0].fire("click");
  assert.equal(body.children.includes(overlay), false, "Close closes");

  await thumb.fire("click");
  closeImageLightbox();
  assert.equal(body.children.some((child) => child.className.includes("image-lightbox")), false);
});

test("Tab stays on the Close button while the lightbox is open", async () => {
  const { document, body } = installFakeDom();
  const node = buildUserMessage({ text: "", images: [{ name: "shot.png", dataUrl: PNG }], files: [] });
  body.append(node);
  await node.all("button")[0].fire("click");
  const close = body.children.find((c) => c.className.includes("image-lightbox")).all("button")[0];
  document.activeElement = null;
  let prevented = false;
  await document.fire("keydown", { key: "Tab", preventDefault() { prevented = true; } });
  assert.equal(prevented, true);
  assert.equal(document.activeElement, close);
  closeImageLightbox();
});
