// Where the reader was in each conversation, so opening it again shows the same place. In this tab's memory only.
// The place is a turn and how far its top was from the top of the view: heights change between two openings.

const LIMIT = 100;
const places = new Map();

/** `place` is `{ turnId, offset }`; null (the reader was at the newest message) forgets it. */
export function rememberPlace(conversationKey, place) {
  places.delete(conversationKey);
  if (!place) return;
  places.set(conversationKey, place);
  if (places.size > LIMIT) places.delete(places.keys().next().value);
}

export function placeIn(conversationKey) {
  return places.get(conversationKey) ?? null;
}

export function _resetForTest() {
  places.clear();
}
