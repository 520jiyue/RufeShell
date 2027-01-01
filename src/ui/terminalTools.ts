import { api, dialogs, friendlyError } from "../api.ts";
import { t } from "../i18n/index.ts";
import { getActiveSession, state } from "../state.ts";
import { applyAppTheme, resolveTerminalTheme } from "../themes.ts";
import type { Session } from "../types.ts";
import { $, formatBytes, notify } from "../utils.ts";
import { looksLikePasswordPrompt } from "../utils/sensitive.ts";
import { getDeduplicatedCommands, recordCommandHistory, updateHistoryOutcome } from "./history.ts";
import { broadcastingCommands, initBroadcastInput, sendSessionInput } from "./broadcast.ts";

interface SearchMatch {
  line: number;
  col: number;
  length: number;
}

let searchMatches: SearchMatch[] = [];
let searchMatchIndex = -1;
let searchTimer: number | undefined;
const commandDrafts = new WeakMap<Session, string>();

const SHELL_ERROR_PATTERN =
  /(command not found|permission denied|no such file or directory|syntax error|not permitted|未找到命令|权限不够)/i;

export async function sendCommandToSession(
  session: Session,
  command: string,
  execute = true,
): Promise<void> {
  if (session.status !== "connected") {
    notify(t("term.notConnected"), true);
    return;
  }

  const payload = execute ? `${command}\r` : command;
  try {
    if (execute && broadcastingCommands(session)) {
      await sendSessionInput(session, payload, command);
      return;
    }
    await sendSessionInput(session, payload);
    if (execute) {
      const entry = recordCommandHistory(session, command, "sent", false);
      if (entry) session.lastHistoryEntryId = entry.id;
    } else {
      session.inputBuffer = command;
    }
  } catch (error) {
    if (execute) recordCommandHistory(session, command, "failed", false);
    notify(friendlyError(error), true);
  }
}

const MAX_LOGICAL_LINE_ROWS = 16;
const PROMPT_COMMAND_PATTERNS = [
  /^PS(?:\s+[^>]+)?\>\s*(.+)$/,
  /^[A-Za-z]:\\[^>]*>\s*(.+)$/,
  /^.+?@[^\r\n$#%❯➜]+?[$#%❯➜]\s+(.+)$/,
  /^\[[^\]]+\]\s*[$#%❯➜]\s+(.+)$/,
  /^[^\r\n]*?[❯➜]\s+(.+)$/,
  /^[$#%]\s+(.+)$/,
];

function isAlternateScreenActive(session: Session): boolean {
  return session.terminal.buffer.active?.type === "alternate";
}

function readActiveTerminalLine(session: Session): string {
  const buffer = session.terminal.buffer.active;
  if (!buffer) return "";
  const cursorAbsY = buffer.baseY + buffer.cursorY;
  let startY = cursorAbsY;
  let steps = 0;
  while (startY > 0 && steps < MAX_LOGICAL_LINE_ROWS) {
    const row = buffer.getLine(startY);
    if (!row || !row.isWrapped) break;
    startY -= 1;
    steps += 1;
  }

  let result = "";
  let y = startY;
  steps = 0;
  while (y < buffer.length && steps < MAX_LOGICAL_LINE_ROWS) {
    const row = buffer.getLine(y);
    if (!row) break;
    if (y > startY && !row.isWrapped) break;
    result += row.translateToString(false);
    y += 1;
    steps += 1;
  }
  return result.trimEnd();
}

function extractCommandFromPromptLine(rawLine: string): string {
  const line = rawLine.trim();
  if (!line) return "";
  for (const pattern of PROMPT_COMMAND_PATTERNS) {
    const match = pattern.exec(line);
    if (match?.[1]?.trim()) {
      return match[1].trim();
    }
  }
  return "";
}

function commitTrackedLine(session: Session): void {
  const buffered = session.inputBuffer;
  const edited = Boolean(session.inputLineEdited);
  session.inputBuffer = "";
  session.inputLineEdited = false;

  const activeLine = readActiveTerminalLine(session);
  if (looksLikePasswordPrompt(activeLine)) {
    return;
  }

  let command = "";
  if (!edited && buffered.trim()) {
    command = buffered;
  } else {
    command = extractCommandFromPromptLine(activeLine) || (buffered.trim() ? buffered : "");
  }

  if (command.trim()) {
    const entry = recordCommandHistory(session, command, "sent", true);
    if (entry) session.lastHistoryEntryId = entry.id;
  }
}

export function trackTerminalInput(session: Session, data: string): void {
  if (isAlternateScreenActive(session) || looksLikePasswordPrompt(session.recentOutputTail)) {
    session.inputBuffer = "";
    session.inputLineEdited = false;
    return;
  }

  for (let i = 0; i < data.length; ) {
    const ch = data[i];

    if (ch === "\x1b") {
      const next = data[i + 1];
      if (next === "[") {
        let j = i + 2;
        while (j < data.length && data.charCodeAt(j) >= 0x20 && data.charCodeAt(j) <= 0x3f) {
          j += 1;
        }
        const finalByte = j < data.length ? data[j] : "";
        const seq = data.slice(i, j + 1);
        // Bracketed paste wrappers (\x1b[200~ / \x1b[201~) and focus events should not mark line edited.
        if (
          seq !== "\x1b[200~" &&
          seq !== "\x1b[201~" &&
          finalByte !== "I" &&
          finalByte !== "O"
        ) {
          session.inputLineEdited = true;
        }
        i = j < data.length ? j + 1 : data.length;
        continue;
      }
      if (next === "O") {
        const key = data[i + 2];
        if (key && "ABCDHF".includes(key)) {
          session.inputLineEdited = true;
        }
        i = Math.min(i + 3, data.length);
        continue;
      }
      if (next === "\x7f" || next === "\b") {
        session.inputBuffer = session.inputBuffer.replace(/\S+\s*$/, "");
        session.inputLineEdited = true;
        i += 2;
        continue;
      }
      i += 1;
      continue;
    }

    if (ch === "\r" || ch === "\n") {
      if (ch === "\r" && data[i + 1] === "\n") {
        i += 2;
      } else {
        i += 1;
      }
      commitTrackedLine(session);
      continue;
    }

    if (ch === "\u0003" || ch === "\u0015") {
      // Ctrl+C or Ctrl+U clears current tracked line
      session.inputBuffer = "";
      session.inputLineEdited = false;
      i += 1;
      continue;
    }

    if (ch === "\u0017") {
      // Ctrl+W deletes previous word
      session.inputBuffer = session.inputBuffer.replace(/\S+\s*$/, "");
      session.inputLineEdited = true;
      i += 1;
      continue;
    }

    if (ch === "\t") {
      session.inputLineEdited = true;
      i += 1;
      continue;
    }

    if (ch === "\x7f" || ch === "\b") {
      session.inputBuffer = session.inputBuffer.slice(0, -1);
      i += 1;
      continue;
    }

    if (ch >= " " && ch !== "\x7f") {
      session.inputBuffer += ch;
    }
    i += 1;
  }
}

export function trackTerminalOutputForHistory(session: Session, chunkText: string): void {
  session.recentOutputTail = (session.recentOutputTail + chunkText).slice(-800);
  if (session.lastHistoryEntryId && SHELL_ERROR_PATTERN.test(chunkText)) {
    updateHistoryOutcome(session.lastHistoryEntryId, "error");
    session.lastHistoryEntryId = undefined;
  }
}

export function clearTerminal(session: Session): void {
  session.terminal.clear();
  session.terminal.focus();
}

export function collectTerminalText(session: Session): string {
  const buffer = session.terminal.buffer.active;
  const lines: string[] = [];
  for (let i = 0; i < buffer.length; i += 1) {
    const line = buffer.getLine(i);
    if (line) lines.push(line.translateToString(true));
  }
  while (lines.length && !lines[lines.length - 1].trim()) {
    lines.pop();
  }
  return lines.join("\n");
}

export async function saveTerminalLog(session: Session): Promise<void> {
  const content = collectTerminalText(session);
  if (!content.trim()) {
    notify(t("term.noOutputToSave"));
    return;
  }
  const safeName = session.profile.name.replace(/[\\/:*?"<>|]/g, "_");
  const stamp = new Date().toISOString().slice(0, 19).replace(/[:T]/g, "-");
  const localPath = await dialogs.pickLogSavePath(`${safeName}-${stamp}.log`);
  if (!localPath) return;

  try {
    const bytes = await api.saveTextLog(localPath, `${content}\n`);
    notify(t("term.logSaved", { size: formatBytes(bytes) }));
  } catch (error) {
    notify(friendlyError(error), true);
  }
}

export function applySettingsToAllTerminals(): void {
  const { font_family, font_size, theme } = state.workbench.settings;
  applyAppTheme(theme);
  const resolvedTheme = resolveTerminalTheme(theme);

  for (const session of state.sessions.values()) {
    session.terminal.options.fontFamily = font_family;
    session.terminal.options.fontSize = font_size;
    session.terminal.options.theme = resolvedTheme;
    if (getActiveSession() === session && session.mode === "terminal") session.fit.fit();
  }
}

function runTerminalSearch(session: Session, query: string, caseSensitive: boolean): void {
  searchMatches = [];
  searchMatchIndex = -1;

  if (!query) {
    $("#terminal-search-count").textContent = "0 / 0";
    session.terminal.clearSelection();
    return;
  }

  const needle = caseSensitive ? query : query.toLowerCase();
  const buffer = session.terminal.buffer.active;
  for (let i = 0; i < buffer.length; i += 1) {
    const line = buffer.getLine(i);
    if (!line) continue;
    const raw = line.translateToString(true);
    const haystack = caseSensitive ? raw : raw.toLowerCase();
    let offset = 0;
    while (offset <= haystack.length - needle.length) {
      const idx = haystack.indexOf(needle, offset);
      if (idx === -1) break;
      searchMatches.push({ line: i, col: idx, length: query.length });
      offset = idx + Math.max(1, needle.length);
    }
  }

  if (searchMatches.length) {
    jumpToMatch(session, searchMatches.length - 1);
  } else {
    $("#terminal-search-count").textContent = "0 / 0";
    session.terminal.clearSelection();
  }
}

function jumpToMatch(session: Session, index: number): void {
  if (!searchMatches.length) return;
  searchMatchIndex = (index + searchMatches.length) % searchMatches.length;
  const match = searchMatches[searchMatchIndex];
  session.terminal.scrollToLine(Math.max(0, match.line - 3));
  // String offsets are UTF-16 indices. xterm selects cells, including wide glyphs.
  const line = session.terminal.buffer.active.getLine(match.line);
  if (!line) return;
  let offset = 0;
  let col = 0;
  let end = 0;
  for (let i = 0; i < line.length && offset < match.col + match.length; i++) {
    const cell = line.getCell(i);
    if (!cell || !cell.getWidth()) continue;
    if (offset <= match.col) col = i;
    offset += cell.getChars().length || 1;
    end = i + cell.getWidth();
  }
  if (end > col) session.terminal.select(col, match.line, end - col);
  $("#terminal-search-count").textContent = `${searchMatchIndex + 1} / ${searchMatches.length}`;
}

export function openTerminalSearch(): void {
  const session = getActiveSession();
  if (session?.mode !== "terminal") return;
  $("#terminal-search-bar").classList.remove("hidden");
  const input = $<HTMLInputElement>("#terminal-search-input");
  input.focus();
  input.select();
  if (input.value) {
    runTerminalSearch(session, input.value, $<HTMLInputElement>("#terminal-search-case").checked);
  }
}

function resetTerminalSearch(): void {
  window.clearTimeout(searchTimer);
  searchTimer = undefined;
  searchMatches = [];
  searchMatchIndex = -1;
  $("#terminal-search-count").textContent = "0 / 0";
  $("#terminal-search-bar").classList.add("hidden");
}

export function activateTerminalTools(session: Session | undefined): void {
  resetTerminalSearch();
  $<HTMLInputElement>("#terminal-search-input").value = "";
  state.historyCursor = -1;
  $<HTMLInputElement>("#quick-command-input").value = session ? commandDrafts.get(session) ?? "" : "";
}

export function closeTerminalSearch(): void {
  resetTerminalSearch();
  getActiveSession()?.terminal.focus();
}

export function initTerminalTools(): void {
  initBroadcastInput();
  const searchInput = $<HTMLInputElement>("#terminal-search-input");
  const searchCase = $<HTMLInputElement>("#terminal-search-case");

  $("#terminal-search-btn").addEventListener("click", openTerminalSearch);
  $("#terminal-search-close").addEventListener("click", closeTerminalSearch);

  $("#terminal-clear-btn").addEventListener("click", () => {
    const session = getActiveSession();
    if (session) clearTerminal(session);
  });

  $("#terminal-save-log-btn").addEventListener("click", () => {
    const session = getActiveSession();
    if (session) void saveTerminalLog(session);
  });

  const triggerSearch = () => {
    window.clearTimeout(searchTimer);
    searchTimer = undefined;
    const session = getActiveSession();
    if (session) runTerminalSearch(session, searchInput.value, searchCase.checked);
  };

  searchInput.addEventListener("input", () => {
    window.clearTimeout(searchTimer);
    searchTimer = window.setTimeout(triggerSearch, 65);
  });
  searchCase.addEventListener("change", triggerSearch);

  searchInput.addEventListener("keydown", event => {
    const session = getActiveSession();
    if (event.key === "Escape") {
      event.preventDefault();
      closeTerminalSearch();
    } else if (event.key === "Enter" && session && !event.isComposing) {
      event.preventDefault();
      if (searchTimer !== undefined || !searchMatches.length) {
        triggerSearch();
      } else {
        jumpToMatch(session, searchMatchIndex + (event.shiftKey ? -1 : 1));
      }
    }
  });

  $("#terminal-search-prev").addEventListener("click", () => {
    if (searchTimer !== undefined) return triggerSearch();
    const session = getActiveSession();
    if (session) jumpToMatch(session, searchMatchIndex - 1);
  });

  $("#terminal-search-next").addEventListener("click", () => {
    if (searchTimer !== undefined) return triggerSearch();
    const session = getActiveSession();
    if (session) jumpToMatch(session, searchMatchIndex + 1);
  });

  // Quick Command Bar (with Up/Down arrow history navigation)
  const cmdInput = $<HTMLInputElement>("#quick-command-input");
  cmdInput.addEventListener("input", () => {
    state.historyCursor = -1;
    const session = getActiveSession();
    if (session) commandDrafts.set(session, cmdInput.value);
  });
  const submitCommand = () => {
    const session = getActiveSession();
    const command = cmdInput.value;
    if (!command.trim() || !session) return;
    if (session.status !== "connected") {
      notify(t("term.notConnected"), true);
      return;
    }
    commandDrafts.delete(session);
    cmdInput.value = "";
    state.historyCursor = -1;
    void sendCommandToSession(session, command, true);
    session.terminal.focus();
  };
  cmdInput.addEventListener("keydown", event => {
    if (event.isComposing) return;
    const session = getActiveSession();
    if (!session) return;
    if (event.key === "ArrowUp") {
      const commands = getDeduplicatedCommands();
      if (!commands.length) return;
      event.preventDefault();
      if (state.historyCursor === -1) commandDrafts.set(session, cmdInput.value);
      state.historyCursor = Math.min(commands.length - 1, state.historyCursor + 1);
      cmdInput.value = commands[state.historyCursor];
    } else if (event.key === "ArrowDown") {
      if (state.historyCursor === -1) return;
      event.preventDefault();
      if (state.historyCursor <= 0) {
        state.historyCursor = -1;
        cmdInput.value = commandDrafts.get(session) ?? "";
      } else {
        state.historyCursor -= 1;
        cmdInput.value = getDeduplicatedCommands()[state.historyCursor] ?? "";
      }
    } else if (event.key === "Enter") {
      event.preventDefault();
      submitCommand();
    }
  });

  $("#quick-command-send").addEventListener("click", submitCommand);
}
