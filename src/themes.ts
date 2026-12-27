import type { ITheme } from "@xterm/xterm";
import { t, type TranslationKey } from "./i18n/index.ts";
import type { TerminalThemeId } from "./types.ts";

export interface TerminalThemeOption {
  id: TerminalThemeId;
  labelKey: TranslationKey;
  appearance: "dark" | "light";
  theme: ITheme;
}

export const TERMINAL_THEMES: TerminalThemeOption[] = [
  {
    id: "obsidian-emerald",
    labelKey: "theme.obsidianEmerald",
    appearance: "dark",
    theme: {
      background: "#0a0e10",
      foreground: "#dce6e0",
      cursor: "#6ee7b7",
      cursorAccent: "#0a0e10",
      selectionBackground: "#264f3d",
      black: "#182024",
      red: "#f87171",
      green: "#3fb950",
      yellow: "#eab308",
      blue: "#60a5fa",
      magenta: "#c084fc",
      cyan: "#2dd4bf",
      white: "#dce6e0",
      brightBlack: "#64748b",
      brightRed: "#fca5a5",
      brightGreen: "#6ee7b7",
      brightYellow: "#fde047",
      brightBlue: "#93c5fd",
      brightMagenta: "#d8b4fe",
      brightCyan: "#5eead4",
      brightWhite: "#f8fafc",
    },
  },
  {
    id: "tokyo-night",
    labelKey: "theme.tokyoNight",
    appearance: "dark",
    theme: {
      background: "#16161e",
      foreground: "#c0caf5",
      cursor: "#7aa2f7",
      cursorAccent: "#16161e",
      selectionBackground: "#283457",
      black: "#15161e",
      red: "#f7768e",
      green: "#73daca",
      yellow: "#e0af68",
      blue: "#7aa2f7",
      magenta: "#bb9af7",
      cyan: "#7dcfff",
      white: "#a9b1d6",
      brightBlack: "#565f89",
      brightRed: "#ff899d",
      brightGreen: "#9ece6a",
      brightYellow: "#e9c46a",
      brightBlue: "#8db6ff",
      brightMagenta: "#cbb2ff",
      brightCyan: "#9ae3ff",
      brightWhite: "#c0caf5",
    },
  },
  {
    id: "dracula",
    labelKey: "theme.dracula",
    appearance: "dark",
    theme: {
      background: "#191a21",
      foreground: "#f8f8f2",
      cursor: "#ff79c6",
      cursorAccent: "#191a21",
      selectionBackground: "#44475a",
      black: "#21222c",
      red: "#ff5555",
      green: "#3dd671",
      yellow: "#f1fa8c",
      blue: "#8be9fd",
      magenta: "#ff79c6",
      cyan: "#8be9fd",
      white: "#f8f8f2",
      brightBlack: "#6272a4",
      brightRed: "#ff6e6e",
      brightGreen: "#69ff94",
      brightYellow: "#ffffa5",
      brightBlue: "#bd93f9",
      brightMagenta: "#ff92df",
      brightCyan: "#a4ffff",
      brightWhite: "#ffffff",
    },
  },
  {
    id: "github-dark",
    labelKey: "theme.githubDark",
    appearance: "dark",
    theme: {
      background: "#0d1117",
      foreground: "#c9d1d9",
      cursor: "#58a6ff",
      cursorAccent: "#0d1117",
      selectionBackground: "#1f3a5f",
      black: "#484f58",
      red: "#ff7b72",
      green: "#3fb950",
      yellow: "#d29922",
      blue: "#58a6ff",
      magenta: "#bc8cff",
      cyan: "#39c5cf",
      white: "#b1bac4",
      brightBlack: "#6e7681",
      brightRed: "#ffa198",
      brightGreen: "#56d364",
      brightYellow: "#e3b341",
      brightBlue: "#79c0ff",
      brightMagenta: "#d2a8ff",
      brightCyan: "#56d4dd",
      brightWhite: "#f0f6fc",
    },
  },
  {
    id: "morning-mist",
    labelKey: "theme.morningMist",
    appearance: "light",
    theme: {
      background: "#ffffff",
      foreground: "#1e293b",
      cursor: "#059669",
      cursorAccent: "#ffffff",
      selectionBackground: "#bbf7d0",
      black: "#1e293b",
      red: "#dc2626",
      green: "#059669",
      yellow: "#b45309",
      blue: "#2563eb",
      magenta: "#7c3aed",
      cyan: "#0891b2",
      white: "#e2e8f0",
      brightBlack: "#64748b",
      brightRed: "#ef4444",
      brightGreen: "#10b981",
      brightYellow: "#d97706",
      brightBlue: "#3b82f6",
      brightMagenta: "#8b5cf6",
      brightCyan: "#06b6d4",
      brightWhite: "#f8fafc",
    },
  },
  {
    id: "solarized-light",
    labelKey: "theme.solarizedLight",
    appearance: "light",
    theme: {
      background: "#fdf6e3",
      foreground: "#586e75",
      cursor: "#2aa198",
      cursorAccent: "#fdf6e3",
      selectionBackground: "#eee8d5",
      black: "#073642",
      red: "#dc322f",
      green: "#859900",
      yellow: "#b58900",
      blue: "#268bd2",
      magenta: "#d33682",
      cyan: "#2aa198",
      white: "#eee8d5",
      brightBlack: "#657b83",
      brightRed: "#cb4b16",
      brightGreen: "#93a1a1",
      brightYellow: "#b58900",
      brightBlue: "#268bd2",
      brightMagenta: "#6c71c4",
      brightCyan: "#2aa198",
      brightWhite: "#fdf6e3",
    },
  },
  {
    id: "catppuccin-latte",
    labelKey: "theme.catppuccinLatte",
    appearance: "light",
    theme: {
      background: "#eff1f5",
      foreground: "#4c4f69",
      cursor: "#179299",
      cursorAccent: "#eff1f5",
      selectionBackground: "#ccd0da",
      black: "#5c5f77",
      red: "#d20f39",
      green: "#40a02b",
      yellow: "#df8e1d",
      blue: "#1e66f5",
      magenta: "#8839ef",
      cyan: "#179299",
      white: "#dce0e8",
      brightBlack: "#6c6f85",
      brightRed: "#e64553",
      brightGreen: "#40a02b",
      brightYellow: "#df8e1d",
      brightBlue: "#1e66f5",
      brightMagenta: "#ea76cb",
      brightCyan: "#04a5e5",
      brightWhite: "#eff1f5",
    },
  },
];

const CJK_MONO_FALLBACK = '"Microsoft YaHei UI", "PingFang SC", "Noto Sans CJK SC"';
const MONO_FALLBACK = `"SF Mono", Menlo, Consolas, "DejaVu Sans Mono", ${CJK_MONO_FALLBACK}, ui-monospace, monospace`;

export const FONT_PRESETS = [
  { label: "Cascadia Mono", labelKey: null, value: `"Cascadia Mono", ${MONO_FALLBACK}` },
  { label: "Consolas", labelKey: null, value: `Consolas, "SF Mono", Menlo, "Courier New", ${CJK_MONO_FALLBACK}, monospace` },
  { label: "JetBrains Mono", labelKey: null, value: `"JetBrains Mono", "Cascadia Mono", ${MONO_FALLBACK}` },
  { label: "Fira Code", labelKey: null, value: `"Fira Code", "Cascadia Mono", ${MONO_FALLBACK}` },
  { label: "", labelKey: "font.systemMono" as TranslationKey, value: `ui-monospace, ${CJK_MONO_FALLBACK}, monospace` },
];

export const DEFAULT_TERMINAL_FONT = FONT_PRESETS[0].value;

export function resolveFontPresetValue(saved?: string): string {
  if (!saved) return DEFAULT_TERMINAL_FONT;
  const exact = FONT_PRESETS.find(item => item.value === saved);
  if (exact) return exact.value;
  const primary = saved.split(",")[0]?.trim().replace(/^["']|["']$/g, "").toLowerCase();
  if (primary === "monospace" || primary === "ui-monospace") {
    return FONT_PRESETS[FONT_PRESETS.length - 1].value;
  }
  return FONT_PRESETS.find(item => item.label && item.label.toLowerCase() === primary)?.value ?? DEFAULT_TERMINAL_FONT;
}

export function getThemeLabel(option: TerminalThemeOption): string {
  return t(option.labelKey);
}

export function getFontLabel(preset: (typeof FONT_PRESETS)[number]): string {
  return preset.labelKey ? t(preset.labelKey) : preset.label;
}

export function findThemeOption(themeId: string): TerminalThemeOption {
  return TERMINAL_THEMES.find(item => item.id === themeId) ?? TERMINAL_THEMES[0];
}

export function resolveTerminalTheme(themeId: string): ITheme {
  return findThemeOption(themeId).theme;
}

export function applyAppTheme(themeId: string): void {
  const option = findThemeOption(themeId);
  document.documentElement.dataset.theme = option.id;
  document.documentElement.dataset.appearance = option.appearance;
  document.documentElement.style.colorScheme = option.appearance;
  const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
  if (meta) meta.content = option.appearance;
}
