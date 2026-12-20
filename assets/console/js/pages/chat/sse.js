// Pure SSE frame parser (no DOM dependencies).

/** Parse a single SSE block into `{ id, event, data }`, or null when it carries no `data:` lines. */
export function parseSseBlock(block) {
  const normalized = String(block || "").replace(/\r\n?/g, "\n");
  const lines = normalized.split("\n");
  let id = null;
  let event = "";
  const dataLines = [];

  for (const line of lines) {
    if (!line || line.startsWith(":")) continue;
    if (line.startsWith("id:")) {
      const rawId = line.slice(3).replace(/^ /, "").trim();
      if (/^-?\d+$/.test(rawId)) id = Number(rawId);
    } else if (line.startsWith("event:")) {
      event = line.slice(6).replace(/^ /, "").trim();
    } else if (line.startsWith("data:")) {
      dataLines.push(line.slice(5).replace(/^ /, ""));
    }
  }

  if (!dataLines.length) return null;
  return { id, event, data: dataLines.join("\n") };
}

/** Create an incremental SSE parser that emits `{ id, event, data }` frames to `onFrame`. */
export function createSseParser(onFrame) {
  const parts = [];
  let previousCR = false;
  let stopped = false;

  function emit(tail) {
    if (parts.length) {
      parts.push(tail);
      tail = parts.join("");
      parts.length = 0;
    }
    const frame = parseSseBlock(tail);
    if (frame && onFrame(frame) === false) stopped = true;
  }

  return {
    feed(chunkText) {
      if (stopped || !chunkText) return !stopped;
      // A CR at the end of the preceding chunk was already consumed as a line break.
      if (previousCR && chunkText.startsWith("\n")) chunkText = chunkText.slice(1);
      previousCR = chunkText.endsWith("\r");
      const chunk = chunkText.replace(/\r\n?/g, "\n");
      let start = 0;
      if (chunk.startsWith("\n") && parts.at(-1)?.endsWith("\n")) {
        emit("");
        start = 1;
      }
      // Look for delimiters only in the new chunk. Join a large, fragmented event once.
      while (!stopped) {
        const end = chunk.indexOf("\n\n", start);
        if (end < 0) {
          if (start < chunk.length) parts.push(chunk.slice(start));
          break;
        }
        emit(chunk.slice(start, end));
        start = end + 2;
      }
      return !stopped;
    },
    flush() {
      if (!stopped && parts.length) emit("");
      return !stopped;
    },
  };
}

/** Read a Fetch Response whose body is `text/event-stream`, invoking `onFrame` for each frame. */
export async function readSseStream(response, onFrame) {
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  const parser = createSseParser(onFrame);

  while (true) {
    const { done, value } = await reader.read();
    if (done) {
      parser.feed(decoder.decode());
      parser.flush();
      break;
    }
    if (!parser.feed(decoder.decode(value, { stream: true }))) {
      if (typeof reader.cancel === "function") await reader.cancel().catch(() => {});
      break;
    }
  }
}
