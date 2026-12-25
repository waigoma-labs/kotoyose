// Turns reads made in the same moment into one request, on lines where each round trip costs more than its size.

/**
 * `one[part](key)` reads one part; `all(key)` reads every part of a key at once, as `{ [part]: value }`. When every part
 * is asked for before the current task ends, all for the same key, `all` is used; otherwise each is read by itself.
 * A part named without a key (`read(part)`) belongs to any key.
 */
export function createPollReader({ one, all }) {
  const parts = Object.keys(one);
  let waiting = null;

  function send(asked) {
    const keys = new Set(asked.map(({ key }) => key).filter((key) => key !== undefined));
    const whole = keys.size === 1 && asked.length === parts.length
      && parts.every((part) => asked.some((item) => item.part === part));
    if (!whole) {
      for (const { part, key, resolve } of asked) resolve(one[part](key));
      return;
    }
    const answer = all([...keys][0]);
    for (const { part, resolve } of asked) {
      resolve(answer.then((value) => {
        // A part the Host could not read is null there: an error here, as when it is read by itself.
        if (value?.[part] == null) throw new Error(`Could not read ${part}`);
        return value[part];
      }));
    }
  }

  return {
    read(part, key) {
      return new Promise((resolve) => {
        if (!waiting) {
          const asked = [];
          waiting = asked;
          queueMicrotask(() => {
            waiting = null;
            send(asked);
          });
        }
        waiting.push({ part, key, resolve });
      });
    },
  };
}
