import { t } from "../i18n/index.ts";
import {
  FILES_MAX_WIDTH,
  FILES_MIN_WIDTH,
  METRICS_MAX_WIDTH,
  METRICS_MIN_WIDTH,
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
} from "../layoutSettings.ts";
import { getActiveSession, persistWorkbenchState, state, supportsLinuxOps, supportsSftp } from "../state.ts";
import { $, attachHorizontalResizer } from "../utils.ts";

type PanelKind = "metrics" | "files";

const TERMINAL_MIN_WIDTH = 300;
// Net handle widths after the negative margins in session.css.
const METRICS_HANDLE_WIDTH = 3;
const FILES_HANDLE_WIDTH = 4;
const BOTH_PANELS_MIN_WIDTH = TERMINAL_MIN_WIDTH + METRICS_MIN_WIDTH + FILES_MIN_WIDTH
  + METRICS_HANDLE_WIDTH + FILES_HANDLE_WIDTH;
let lastWorkspaceWidth = 0;
let filesAutoHidden = false;

function sidebarWidthBounds(): { minimum: number; maximum: number } {
  const workspace = $(".workspace");
  const workspaceWidth = workspace.clientWidth || window.innerWidth;
  return {
    minimum: SIDEBAR_MIN_WIDTH,
    maximum: Math.max(SIDEBAR_MIN_WIDTH, Math.min(SIDEBAR_MAX_WIDTH, workspaceWidth - 520)),
  };
}

function applySidebarWidth(preferred: number): void {
  const { minimum, maximum } = sidebarWidthBounds();
  const width = Math.round(Math.min(maximum, Math.max(minimum, preferred)));
  $(".workspace").style.setProperty("--sidebar-width", `${width}px`);
  const resizer = $("#sidebar-resizer");
  resizer.setAttribute("aria-valuemin", String(minimum));
  resizer.setAttribute("aria-valuemax", String(maximum));
  resizer.setAttribute("aria-valuenow", String(width));
}

function applyPanelState(kind: PanelKind, visible: boolean, width: number): void {
  const panel = $(kind === "metrics" ? "#metrics-panel" : "#files-panel");
  const resizer = $(kind === "metrics" ? "#metrics-resizer" : "#files-resizer");
  const toggle = $<HTMLButtonElement>(kind === "metrics" ? "#toggle-metrics" : "#toggle-files");
  panel.style.width = `${Math.round(width)}px`;
  panel.classList.toggle("hidden", !visible);
  resizer.classList.toggle("hidden", !visible);
  toggle.classList.toggle("active", visible);
  toggle.title = t(
    kind === "metrics"
      ? visible ? "session.hideMetrics" : "session.showMetrics"
      : visible ? "session.hideFiles" : "session.showFiles",
  );
}

export function applyPersistedLayout(): void {
  const layout = state.workbench.settings.layout;
  state.sidebarCollapsed = layout.sidebar_collapsed;
  $("#app-shell").classList.toggle("sidebar-collapsed", layout.sidebar_collapsed);
  const sidebarToggle = $<HTMLButtonElement>("#toggle-sidebar");
  sidebarToggle.classList.toggle("active", !layout.sidebar_collapsed);
  sidebarToggle.title = t(
    layout.sidebar_collapsed ? "titlebar.expandSidebar" : "titlebar.collapseSidebar",
  );
  applySidebarWidth(layout.sidebar_width);
}

// Only explicit user actions update the saved layout. Hidden views report zero width.
export function syncSessionPanels(): void {
  const session = getActiveSession();
  if (!session) return;
  const width = $("#session-view").clientWidth;
  if (!width) return;
  if (supportsSftp(session) && width !== lastWorkspaceWidth) {
    if (width < 820 && (!lastWorkspaceWidth || lastWorkspaceWidth >= 820)) filesAutoHidden = true;
    else if (width >= 980) filesAutoHidden = false;
    lastWorkspaceWidth = width;
  }

  const layout = state.workbench.settings.layout;
  const filesVisible = supportsSftp(session) && layout.files_visible && !filesAutoHidden;
  const metricsVisible = supportsLinuxOps(session) && layout.metrics_visible
    && (!filesVisible || width >= BOTH_PANELS_MIN_WIDTH);
  const available = width - TERMINAL_MIN_WIDTH
    - (metricsVisible ? METRICS_HANDLE_WIDTH : 0) - (filesVisible ? FILES_HANDLE_WIDTH : 0);
  const metricsLimit = available - (filesVisible ? FILES_MIN_WIDTH : 0);
  const metricsWidth = Math.max(METRICS_MIN_WIDTH, Math.min(layout.metrics_width, metricsLimit));
  const filesLimit = available - (metricsVisible ? metricsWidth : 0);
  const filesWidth = Math.max(FILES_MIN_WIDTH, Math.min(layout.files_width, filesLimit));
  applyPanelState("metrics", metricsVisible, metricsWidth);
  applyPanelState("files", filesVisible, filesWidth);
}

export function recordSidebarState(): void {
  const layout = state.workbench.settings.layout;
  layout.sidebar_collapsed = state.sidebarCollapsed;
  void persistWorkbenchState();
}

export function setPanelVisibility(kind: PanelKind, visible: boolean): void {
  const layout = state.workbench.settings.layout;
  if (kind === "metrics") {
    layout.metrics_visible = visible;
    if (visible && $("#session-view").clientWidth < BOTH_PANELS_MIN_WIDTH) filesAutoHidden = true;
    else if (!visible) filesAutoHidden = false;
  } else {
    filesAutoHidden = false;
    layout.files_visible = visible;
  }
  syncSessionPanels();
  void persistWorkbenchState();
}

function initPanelResizer(kind: PanelKind): void {
  const panel = $(`#${kind}-panel`);
  const metrics = kind === "metrics";
  const maxWidth = metrics ? METRICS_MAX_WIDTH : FILES_MAX_WIDTH;
  attachHorizontalResizer({
    resizer: $(`#${kind}-resizer`),
    panel,
    direction: metrics ? 1 : -1,
    minWidth: metrics ? METRICS_MIN_WIDTH : FILES_MIN_WIDTH,
    getMaxWidth: () => Math.min(
      maxWidth,
      panel.offsetWidth + $(".session-content").clientWidth - TERMINAL_MIN_WIDTH,
    ),
    onResize: width => { panel.style.width = `${width}px`; },
    onFinish: width => {
      const layout = state.workbench.settings.layout;
      if (metrics) layout.metrics_width = width;
      else layout.files_width = width;
      void persistWorkbenchState();
    },
  });
}

export function initLayoutPersistence(): void {
  initPanelResizer("metrics");
  initPanelResizer("files");
  new ResizeObserver(syncSessionPanels).observe($("#session-view"));

  const resizer = $("#sidebar-resizer");
  attachHorizontalResizer({
    resizer,
    panel: $("#sidebar"),
    direction: 1,
    minWidth: SIDEBAR_MIN_WIDTH,
    getMaxWidth: () => sidebarWidthBounds().maximum,
    onResize: applySidebarWidth,
    onFinish: width => {
      state.workbench.settings.layout.sidebar_width = width;
      recordSidebarState();
    },
  });

  resizer.addEventListener("keydown", event => {
    const { minimum, maximum } = sidebarWidthBounds();
    let next = $("#sidebar").offsetWidth;
    if (event.key === "ArrowLeft") next -= event.shiftKey ? 24 : 8;
    else if (event.key === "ArrowRight") next += event.shiftKey ? 24 : 8;
    else if (event.key === "Home") next = SIDEBAR_DEFAULT_WIDTH;
    else return;
    event.preventDefault();
    state.workbench.settings.layout.sidebar_width = Math.min(maximum, Math.max(minimum, next));
    applySidebarWidth(next);
    recordSidebarState();
  });

  window.addEventListener("resize", () => applySidebarWidth(state.workbench.settings.layout.sidebar_width));
}
