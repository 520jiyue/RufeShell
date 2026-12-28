import type { WorkbenchLayoutSettings } from "./types.ts";

export const SIDEBAR_DEFAULT_WIDTH = 252;
export const SIDEBAR_MIN_WIDTH = 200;
export const SIDEBAR_MAX_WIDTH = 420;
export const METRICS_DEFAULT_WIDTH = 256;
export const METRICS_MIN_WIDTH = 185;
export const METRICS_MAX_WIDTH = 440;
export const FILES_DEFAULT_WIDTH = 320;
export const FILES_MIN_WIDTH = 250;
export const FILES_MAX_WIDTH = 620;

function boundedInteger(value: unknown, fallback: number, minimum: number, maximum: number): number {
  const numeric = Number(value);
  if (!Number.isFinite(numeric)) return fallback;
  return Math.round(Math.min(maximum, Math.max(minimum, numeric)));
}

export function defaultLayoutSettings(): WorkbenchLayoutSettings {
  return {
    sidebar_width: SIDEBAR_DEFAULT_WIDTH,
    sidebar_collapsed: false,
    metrics_visible: true,
    metrics_width: METRICS_DEFAULT_WIDTH,
    files_visible: true,
    files_width: FILES_DEFAULT_WIDTH,
  };
}

export function normalizeLayoutSettings(
  value?: Partial<WorkbenchLayoutSettings> | null,
): WorkbenchLayoutSettings {
  const defaults = defaultLayoutSettings();
  return {
    sidebar_width: boundedInteger(
      value?.sidebar_width,
      defaults.sidebar_width,
      SIDEBAR_MIN_WIDTH,
      SIDEBAR_MAX_WIDTH,
    ),
    sidebar_collapsed: typeof value?.sidebar_collapsed === "boolean"
      ? value.sidebar_collapsed
      : defaults.sidebar_collapsed,
    metrics_visible: typeof value?.metrics_visible === "boolean"
      ? value.metrics_visible
      : defaults.metrics_visible,
    metrics_width: boundedInteger(
      value?.metrics_width,
      defaults.metrics_width,
      METRICS_MIN_WIDTH,
      METRICS_MAX_WIDTH,
    ),
    files_visible: typeof value?.files_visible === "boolean"
      ? value.files_visible
      : defaults.files_visible,
    files_width: boundedInteger(
      value?.files_width,
      defaults.files_width,
      FILES_MIN_WIDTH,
      FILES_MAX_WIDTH,
    ),
  };
}
