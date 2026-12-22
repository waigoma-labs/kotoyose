// Pure helpers for what a user message carried: images and attached text files (no DOM).
// The live path reads `record.attachments`; a stored turn is rebuilt from its prompt text and its stored messages.

const IMAGE_DATA_URL = /^data:image\/(png|jpeg|gif|webp);base64,/i;
const ATTACHED_FILE_BLOCK = /<attached_file name="([^"]*)">[\s\S]*?<\/attached_file>\n*/g;
// Host が作る、ファイル添付のブロック (内容ではなく置き場所を持つ)。テキストの添付とは 1 行目で見分ける。
const SAVED_FILE_BLOCK = /<attached_file name="([^"]*)">\nThis file was saved on the machine that runs this turn\.([\s\S]*?)<\/attached_file>\n*/g;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** Images stored on the last user message of a turn (`metadata.messages` image_url parts), with their count before validation. */
export function storedUserImages(turn) {
  const messages = turn?.metadata?.messages;
  const content = Array.isArray(messages) ? messages.findLast((message) => message?.role === "user")?.content : null;
  const parts = Array.isArray(content) ? content.filter((part) => part?.type === "image_url") : [];
  const images = parts.flatMap((part, index) => {
    const dataUrl = part.image_url?.url;
    if (typeof dataUrl !== "string" || !IMAGE_DATA_URL.test(dataUrl)) return [];
    return [{ kind: "image", name: `Image ${index + 1}`, dataUrl }];
  });
  return { images, total: parts.length };
}

/** Split `<attached_file name="…">…</attached_file>` blocks out of a prompt: the remaining text and the file names. */
export function splitAttachedFiles(prompt) {
  const text = typeof prompt === "string" ? prompt : "";
  const files = [];
  const rest = text.replace(ATTACHED_FILE_BLOCK, (_block, name) => {
    files.push(name);
    return "";
  });
  return { text: rest.trim(), files };
}

/** `machine:` の行 (`host` か `child "名前"`) を、API の形 (`host` / `child:名前`) にする。 */
function machineId(line) {
  if (line === "host") return "host";
  const child = /^child[ :]"?(.+?)"?$/.exec(line ?? "");
  return child ? `child:${child[1]}` : null;
}

/**
 * Splits the saved-file blocks out of a stored prompt: the remaining text and `{ id, name, size, machine }` of each.
 * A block without a usable id stays in the text (it cannot be attached again).
 */
export function savedFiles(prompt) {
  const text = typeof prompt === "string" ? prompt : "";
  const files = [];
  const rest = text.replace(SAVED_FILE_BLOCK, (block, name, body) => {
    const field = (key) => new RegExp(`^${key}: (.*)$`, "m").exec(body)?.[1]?.trim();
    const id = field("id");
    if (!id || !UUID.test(id)) return block;
    files.push({ id, name, size: Number.parseInt(field("size") ?? "", 10) || 0, machine: machineId(field("machine")) });
    return "";
  });
  return { text: files.length ? rest.trim() : text, files };
}

/**
 * What to show above/inside a user bubble: `{ text, images: [{ name, dataUrl }], files: [name] }`.
 * A live turn lists its attachments; a stored turn derives images from its messages and files from the prompt.
 */
export function userMessageParts(turn, cleanPrompt) {
  const { text, files } = splitAttachedFiles(cleanPrompt);
  if (Array.isArray(turn?.attachments) && turn.attachments.length) {
    return {
      text,
      images: turn.attachments.filter((item) => item.kind === "image" && item.dataUrl)
        .map((item) => ({ name: item.name, dataUrl: item.dataUrl })),
      files: turn.attachments.filter((item) => item.kind !== "image").map((item) => item.name),
    };
  }
  return {
    text,
    images: storedUserImages(turn).images.map(({ name, dataUrl }) => ({ name, dataUrl })),
    files,
  };
}
