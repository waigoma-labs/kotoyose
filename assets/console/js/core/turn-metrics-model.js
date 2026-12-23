export function formatGenerationRate(rate, estimated) {
  if (!Number.isFinite(rate)) return null;
  return estimated ? `≈ ${rate.toFixed(0)} tok/s` : `${rate.toFixed(1)} tok/s`;
}

export function formatTtft(ms) {
  if (!Number.isFinite(ms)) return null;
  const tenths = Math.round(ms / 100);
  const seconds = tenths < 100 ? (tenths / 10).toFixed(1) : (ms / 1000).toFixed(0);
  return `TTFT ${seconds}s`;
}

export const ESTIMATED_RATE_TITLE = "Estimated from characters (≈4 per token)";

const MEASURED_RATE_TITLES = Object.freeze({
  server: "Measured by the server",
  measured: "Measured by Kotoyose",
});

export function rateSourceTitle({ gen_source: source, estimated } = {}) {
  return estimated ? ESTIMATED_RATE_TITLE : MEASURED_RATE_TITLES[source] ?? null;
}

export function generationRateDisplay(item) {
  const metrics = item?.metrics ?? {};
  const text = formatGenerationRate(metrics.tokens_per_second, metrics.estimated);
  return text === null ? null : { text, title: rateSourceTitle(metrics) };
}

export function sameTurnMetrics(left, right) {
  return left === right || (
    left != null && right != null
    && left.ttft_ms === right.ttft_ms
    && left.gen_ms === right.gen_ms
    && left.tokens === right.tokens
    && left.estimated === right.estimated
    && left.tokens_per_second === right.tokens_per_second
    && left.gen_source === right.gen_source
  );
}
