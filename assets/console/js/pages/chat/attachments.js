import { keepsUnsaved } from "../../core/unsaved.js";
import { attachmentRoute } from "./file-attachment-model.js";

// 中身を読んでいる最中の添付は、まだどの札にも下書きにも無い。
let reading = 0;
keepsUnsaved(() => reading > 0);

export function formatBytes(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

function readAsDataUrl(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result || ""));
    reader.onerror = () => reject(new Error(`Could not read ${file.name}`));
    reader.readAsDataURL(file);
  });
}

function readAsText(file) {
  if (typeof file.text === "function") return file.text();
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result || ""));
    reader.onerror = () => reject(new Error(`Could not read ${file.name}`));
    reader.readAsText(file);
  });
}

function looksBinary(text) {
  return text.includes("\u0000");
}

export function composeOutgoingContent(rawText, attachments) {
  const textAttachments = attachments.filter((item) => item.kind === "text");
  const imageAttachments = attachments.filter((item) => item.kind === "image");
  const prefix = textAttachments
    .map((item) => `<attached_file name="${item.name.replaceAll('"', "'")}">\n${item.text}\n</attached_file>`)
    .join("\n\n");
  const fullText = prefix ? (rawText ? `${prefix}\n\n${rawText}` : prefix) : rawText;
  if (!imageAttachments.length) return fullText;
  const parts = [];
  if (fullText) parts.push({ type: "text", text: fullText });
  for (const img of imageAttachments) {
    parts.push({ type: "image_url", image_url: { url: img.dataUrl } });
  }
  return parts;
}

/**
 * 選んだファイルを添付にする。画像と小さいテキストはここで中身を読み、それ以外 (binary・上限超え) は
 * `onFile` (ファイル添付) に渡す。
 */
export async function readAttachments(fileList, getAttachments, onFile) {
  reading += 1;
  try {
    await readEach(fileList, getAttachments, onFile);
  } finally {
    reading -= 1;
  }
}

async function readEach(fileList, getAttachments, onFile) {
  let totalTextBytes = getAttachments()
    .filter((item) => item.kind === "text")
    .reduce((sum, item) => sum + item.size, 0);
  for (const file of Array.from(fileList || [])) {
    const route = attachmentRoute(file, totalTextBytes);
    if (route === "image") {
      const dataUrl = await readAsDataUrl(file);
      getAttachments().push({ kind: "image", name: file.name, size: file.size, mime: file.type, dataUrl });
    } else if (route === "file") {
      onFile(file);
    } else {
      const text = await readAsText(file);
      if (looksBinary(text)) {
        onFile(file);
        continue;
      }
      totalTextBytes += file.size;
      getAttachments().push({ kind: "text", name: file.name, size: file.size, text });
    }
  }
}
