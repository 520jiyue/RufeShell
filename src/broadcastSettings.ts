export const DEFAULT_BROADCAST_IDLE_MINUTES = 5;
export const MIN_BROADCAST_IDLE_MINUTES = 1;
export const MAX_BROADCAST_IDLE_MINUTES = 60;

export function normalizeBroadcastIdleMinutes(
  value: unknown,
  fallback = DEFAULT_BROADCAST_IDLE_MINUTES,
): number | null {
  if (value === undefined) return fallback;
  if (value === null) return null;
  if (typeof value === "string" && value.trim() === "") return fallback;
  const numeric = Number(value);
  if (!Number.isFinite(numeric)) return fallback;
  return Math.round(
    Math.min(MAX_BROADCAST_IDLE_MINUTES, Math.max(MIN_BROADCAST_IDLE_MINUTES, numeric)),
  );
}
