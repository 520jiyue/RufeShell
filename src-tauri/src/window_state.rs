use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{
    Monitor, PhysicalPosition, PhysicalSize, Position, Runtime, Size, WebviewWindow, Window,
};

const STATE_VERSION: u8 = 1;
const MIN_WIDTH: u32 = 1024;
const MIN_HEIGHT: u32 = 680;
const SAVE_DELAY: Duration = Duration::from_millis(350);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct SavedWindowState {
    version: u8,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    maximized: bool,
    scale_factor: f64,
    monitor_name: Option<String>,
    offset_x: f64,
    offset_y: f64,
}

impl Default for SavedWindowState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            x: 0,
            y: 0,
            width: 1440,
            height: 900,
            maximized: false,
            scale_factor: 1.0,
            monitor_name: None,
            offset_x: 0.0,
            offset_y: 0.0,
        }
    }
}

#[derive(Debug, Clone)]
struct MonitorArea {
    name: Option<String>,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale_factor: f64,
}

impl MonitorArea {
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x
            && y >= self.y
            && x < self.x.saturating_add(self.width as i32)
            && y < self.y.saturating_add(self.height as i32)
    }
}

#[derive(Clone)]
pub struct WindowStateManager {
    path: Arc<PathBuf>,
    latest: Arc<Mutex<Option<SavedWindowState>>>,
    generation: Arc<AtomicU64>,
}

pub trait ManagedWindow {
    fn outer_position(&self) -> tauri::Result<PhysicalPosition<i32>>;
    fn inner_size(&self) -> tauri::Result<PhysicalSize<u32>>;
    fn scale_factor(&self) -> tauri::Result<f64>;
    fn current_monitor(&self) -> tauri::Result<Option<Monitor>>;
    fn primary_monitor(&self) -> tauri::Result<Option<Monitor>>;
    fn available_monitors(&self) -> tauri::Result<Vec<Monitor>>;
    fn is_maximized(&self) -> tauri::Result<bool>;
    fn set_size(&self, size: Size) -> tauri::Result<()>;
    fn set_position(&self, position: Position) -> tauri::Result<()>;
    fn maximize(&self) -> tauri::Result<()>;
}

impl<R: Runtime> ManagedWindow for Window<R> {
    fn outer_position(&self) -> tauri::Result<PhysicalPosition<i32>> {
        Window::outer_position(self)
    }

    fn inner_size(&self) -> tauri::Result<PhysicalSize<u32>> {
        Window::inner_size(self)
    }

    fn scale_factor(&self) -> tauri::Result<f64> {
        Window::scale_factor(self)
    }

    fn current_monitor(&self) -> tauri::Result<Option<Monitor>> {
        Window::current_monitor(self)
    }

    fn primary_monitor(&self) -> tauri::Result<Option<Monitor>> {
        Window::primary_monitor(self)
    }

    fn available_monitors(&self) -> tauri::Result<Vec<Monitor>> {
        Window::available_monitors(self)
    }

    fn is_maximized(&self) -> tauri::Result<bool> {
        Window::is_maximized(self)
    }

    fn set_size(&self, size: Size) -> tauri::Result<()> {
        Window::set_size(self, size)
    }

    fn set_position(&self, position: Position) -> tauri::Result<()> {
        Window::set_position(self, position)
    }

    fn maximize(&self) -> tauri::Result<()> {
        Window::maximize(self)
    }
}

impl<R: Runtime> ManagedWindow for WebviewWindow<R> {
    fn outer_position(&self) -> tauri::Result<PhysicalPosition<i32>> {
        WebviewWindow::outer_position(self)
    }

    fn inner_size(&self) -> tauri::Result<PhysicalSize<u32>> {
        WebviewWindow::inner_size(self)
    }

    fn scale_factor(&self) -> tauri::Result<f64> {
        WebviewWindow::scale_factor(self)
    }

    fn current_monitor(&self) -> tauri::Result<Option<Monitor>> {
        WebviewWindow::current_monitor(self)
    }

    fn primary_monitor(&self) -> tauri::Result<Option<Monitor>> {
        WebviewWindow::primary_monitor(self)
    }

    fn available_monitors(&self) -> tauri::Result<Vec<Monitor>> {
        WebviewWindow::available_monitors(self)
    }

    fn is_maximized(&self) -> tauri::Result<bool> {
        WebviewWindow::is_maximized(self)
    }

    fn set_size(&self, size: Size) -> tauri::Result<()> {
        WebviewWindow::set_size(self, size)
    }

    fn set_position(&self, position: Position) -> tauri::Result<()> {
        WebviewWindow::set_position(self, position)
    }

    fn maximize(&self) -> tauri::Result<()> {
        WebviewWindow::maximize(self)
    }
}

impl WindowStateManager {
    pub fn open(directory: PathBuf) -> Self {
        fs::create_dir_all(&directory).ok();
        let path = directory.join("window-state.json");
        let saved = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<SavedWindowState>(&bytes).ok())
            .filter(|state| state.version <= STATE_VERSION);
        Self {
            path: Arc::new(path),
            latest: Arc::new(Mutex::new(saved)),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn restore<W: ManagedWindow>(&self, window: &W) {
        let saved = self
            .latest
            .lock()
            .ok()
            .and_then(|state| state.clone());
        let Some(saved) = saved else {
            return;
        };
        let monitors = window
            .available_monitors()
            .unwrap_or_default()
            .iter()
            .map(monitor_area)
            .collect::<Vec<_>>();
        let primary = window
            .primary_monitor()
            .ok()
            .flatten()
            .map(|monitor| monitor_area(&monitor));
        let Some((position, size)) = restore_rect(&saved, &monitors, primary.as_ref()) else {
            return;
        };
        let _ = window.set_size(Size::Physical(PhysicalSize::new(size.0, size.1)));
        let _ = window.set_position(Position::Physical(PhysicalPosition::new(
            position.0,
            position.1,
        )));
        if saved.maximized {
            let _ = window.maximize();
        }
    }

    pub fn capture<W: ManagedWindow>(&self, window: &W) {
        let Ok(mut latest) = self.latest.lock() else {
            return;
        };
        let maximized = window.is_maximized().unwrap_or(false);
        if maximized {
            let mut state = latest.clone().unwrap_or_default();
            state.maximized = true;
            *latest = Some(state);
            return;
        }
        let Ok(position) = window.outer_position() else {
            return;
        };
        let Ok(size) = window.inner_size() else {
            return;
        };
        let monitor = window.current_monitor().ok().flatten();
        let scale_factor = monitor
            .as_ref()
            .map(Monitor::scale_factor)
            .unwrap_or_else(|| window.scale_factor().unwrap_or(1.0))
            .max(0.25);
        let (offset_x, offset_y) = monitor
            .as_ref()
            .map(|monitor| {
                let area = monitor_area(monitor);
                (
                    f64::from(position.x.saturating_sub(area.x)) / scale_factor,
                    f64::from(position.y.saturating_sub(area.y)) / scale_factor,
                )
            })
            .unwrap_or((0.0, 0.0));
        *latest = Some(SavedWindowState {
            version: STATE_VERSION,
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
            maximized: false,
            scale_factor,
            monitor_name: monitor.and_then(|monitor| monitor.name().cloned()),
            offset_x,
            offset_y,
        });
    }

    pub fn schedule_save<W: ManagedWindow>(&self, window: &W) {
        self.capture(window);
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let manager = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(SAVE_DELAY).await;
            if manager.generation.load(Ordering::SeqCst) == generation {
                let _ = manager.save_latest();
            }
        });
    }

    pub fn capture_and_save<W: ManagedWindow>(&self, window: &W) -> Result<(), String> {
        if window.is_maximized().unwrap_or(false) {
            if let Ok(mut latest) = self.latest.lock() {
                if let Some(state) = latest.as_mut() {
                    state.maximized = true;
                }
            }
        } else {
            self.capture(window);
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.save_latest()
    }

    fn save_latest(&self) -> Result<(), String> {
        let state = self
            .latest
            .lock()
            .map_err(|_| "窗口状态锁不可用".to_string())?
            .clone()
            .unwrap_or_default();
        let json = serde_json::to_vec_pretty(&state).map_err(|error| error.to_string())?;
        write_atomic(&self.path, &json).map_err(|error| error.to_string())
    }
}

fn monitor_area(monitor: &Monitor) -> MonitorArea {
    let work_area = monitor.work_area();
    MonitorArea {
        name: monitor.name().cloned(),
        x: work_area.position.x,
        y: work_area.position.y,
        width: work_area.size.width,
        height: work_area.size.height,
        scale_factor: monitor.scale_factor().max(0.25),
    }
}

fn restore_rect(
    saved: &SavedWindowState,
    monitors: &[MonitorArea],
    primary: Option<&MonitorArea>,
) -> Option<((i32, i32), (u32, u32))> {
    if monitors.is_empty() {
        return primary.map(|area| constrain(saved, area, true));
    }
    let named = saved
        .monitor_name
        .as_ref()
        .and_then(|name| monitors.iter().find(|monitor| monitor.name.as_ref() == Some(name)));
    let area = named
        .or_else(|| monitors.iter().find(|monitor| monitor.contains(saved.x, saved.y)))
        .or_else(|| {
            monitors.iter().min_by_key(|monitor| {
                let center_x = monitor.x.saturating_add(monitor.width as i32 / 2);
                let center_y = monitor.y.saturating_add(monitor.height as i32 / 2);
                i64::from(saved.x.saturating_sub(center_x)).abs()
                    + i64::from(saved.y.saturating_sub(center_y)).abs()
            })
        })
        .or(primary)?;
    Some(constrain(saved, area, named.is_some()))
}

fn constrain(
    saved: &SavedWindowState,
    monitor: &MonitorArea,
    preserve_offset: bool,
) -> ((i32, i32), (u32, u32)) {
    let ratio = (monitor.scale_factor / saved.scale_factor.max(0.25)).clamp(0.5, 2.0);
    let min_width = MIN_WIDTH.min(monitor.width);
    let min_height = MIN_HEIGHT.min(monitor.height);
    let width = (f64::from(saved.width) * ratio)
        .round()
        .clamp(f64::from(min_width), f64::from(monitor.width)) as u32;
    let height = (f64::from(saved.height) * ratio)
        .round()
        .clamp(f64::from(min_height), f64::from(monitor.height)) as u32;
    let preferred_x = if preserve_offset {
        monitor.x
            + (saved.offset_x * monitor.scale_factor)
                .round()
                .clamp(0.0, f64::from(monitor.width.saturating_sub(width))) as i32
    } else {
        monitor.x + (monitor.width.saturating_sub(width) / 2) as i32
    };
    let preferred_y = if preserve_offset {
        monitor.y
            + (saved.offset_y * monitor.scale_factor)
                .round()
                .clamp(0.0, f64::from(monitor.height.saturating_sub(height))) as i32
    } else {
        monitor.y + (monitor.height.saturating_sub(height) / 2) as i32
    };
    ((preferred_x, preferred_y), (width, height))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, bytes)?;
    crate::store::replace_file(&temp, path).map_err(|error| std::io::Error::other(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(name: &str, x: i32, y: i32, width: u32, height: u32) -> MonitorArea {
        MonitorArea {
            name: Some(name.into()),
            x,
            y,
            width,
            height,
            scale_factor: 1.0,
        }
    }

    #[test]
    fn restores_position_on_the_same_monitor_after_work_area_changes() {
        let saved = SavedWindowState {
            x: -1500,
            y: 40,
            width: 1440,
            height: 900,
            scale_factor: 1.0,
            monitor_name: Some("left".into()),
            offset_x: 20.0,
            offset_y: 40.0,
            ..Default::default()
        };
        let monitors = [area("left", -1920, 0, 1600, 1040)];
        assert_eq!(
            restore_rect(&saved, &monitors, None),
            Some(((-1900, 40), (1440, 900)))
        );
    }

    #[test]
    fn centers_on_available_monitor_when_saved_monitor_is_missing() {
        let saved = SavedWindowState {
            x: 5000,
            y: 5000,
            width: 1600,
            height: 1000,
            offset_x: 500.0,
            offset_y: 500.0,
            monitor_name: Some("removed".into()),
            ..Default::default()
        };
        let monitors = [area("primary", 0, 0, 1920, 1040)];
        assert_eq!(
            restore_rect(&saved, &monitors, None),
            Some(((160, 20), (1600, 1000)))
        );
    }

    #[test]
    fn clamps_small_sizes_and_offsets_to_the_work_area() {
        let saved = SavedWindowState {
            width: 300,
            height: 200,
            monitor_name: Some("primary".into()),
            offset_x: 1800.0,
            offset_y: 900.0,
            ..Default::default()
        };
        let monitors = [area("primary", 0, 0, 1920, 1040)];
        assert_eq!(
            restore_rect(&saved, &monitors, None),
            Some(((896, 360), (1024, 680)))
        );
    }

    #[test]
    fn converts_logical_offset_and_size_between_scale_factors() {
        let saved = SavedWindowState {
            width: 1440,
            height: 900,
            scale_factor: 1.0,
            monitor_name: Some("primary".into()),
            offset_x: 50.0,
            offset_y: 25.0,
            ..Default::default()
        };
        let monitors = [MonitorArea {
            name: Some("primary".into()),
            x: 0,
            y: 0,
            width: 3840,
            height: 2160,
            scale_factor: 2.0,
        }];
        assert_eq!(
            restore_rect(&saved, &monitors, None),
            Some(((100, 50), (2880, 1800)))
        );
    }

    #[test]
    fn atomic_state_round_trips_and_ignores_invalid_files() {
        let directory = tempfile::tempdir().unwrap();
        let manager = WindowStateManager::open(directory.path().to_path_buf());
        let state = SavedWindowState {
            x: 12,
            y: 34,
            width: 1280,
            height: 800,
            monitor_name: Some("main".into()),
            ..Default::default()
        };
        *manager.latest.lock().unwrap() = Some(state.clone());
        manager.save_latest().unwrap();
        let reopened = WindowStateManager::open(directory.path().to_path_buf());
        let restored = reopened.latest.lock().unwrap().clone().unwrap();
        assert_eq!(restored.x, state.x);
        assert_eq!(restored.width, state.width);

        fs::write(directory.path().join("window-state.json"), b"{invalid").unwrap();
        let invalid = WindowStateManager::open(directory.path().to_path_buf());
        assert!(invalid.latest.lock().unwrap().is_none());
    }
}
