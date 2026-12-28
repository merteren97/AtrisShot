use ab_glyph::{point, Font, FontArc, PxScale, ScaleFont};
use arboard::{Clipboard, ImageData};
use image::{Rgba, RgbaImage};
use rand::{distr::Alphanumeric, Rng};
use screenshots::Screen;
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, Position, Size,
    State, WindowEvent,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

mod auth;
mod session_store;

const DEFAULT_SHORTCUT: &str = "Ctrl+Shift+S";
const DEFAULT_OVERLAY_SHORTCUT: &str = "Ctrl+Shift+O";
const ANNOTATION_FONT_BYTES: &[u8] = include_bytes!("../../public/brand/NotoSans-Regular.ttf");

#[derive(Clone, Default)]
struct ShotStore {
    entries: Arc<Mutex<Vec<ShotHistoryEntry>>>,
}

#[derive(Clone, Default)]
struct RegisteredShortcuts {
    capture: Arc<Mutex<Option<Shortcut>>>,
    overlay: Arc<Mutex<Option<Shortcut>>>,
}

struct FrozenCaptureSession {
    session_id: String,
    image: RgbaImage,
    bounds: VirtualDisplayBounds,
    windows: Vec<WindowTarget>,
    preview_data_url: String,
}

#[derive(Default)]
struct FrozenCaptureState(Mutex<Option<FrozenCaptureSession>>);

#[derive(Clone, Debug, Default)]
enum OverlayWatchMode {
    #[default]
    Disarmed,
    ArmedEdge {
        corner: String,
        display_id: String,
        cooldown_until: Instant,
    },
    WatchExpanded {
        pos: PhysicalPosition<i32>,
        size: PhysicalSize<u32>,
        scale: f64,
        opened_by_edge: bool,
        entered_once: bool,
        grace_until: Instant,
        outside_since: Option<Instant>,
    },
}

#[derive(Default)]
struct OverlayEdgeWatchState {
    mode: OverlayWatchMode,
    active_item_count: u32,
    last_edge_reveal: Option<Instant>,
}

#[derive(Default)]
struct OverlayEdgeWatcher {
    state: Mutex<OverlayEdgeWatchState>,
    wake: Condvar,
}

impl OverlayEdgeWatcher {
    fn set_disarmed(&self, active_item_count: u32) {
        if let Ok(mut guard) = self.state.lock() {
            guard.active_item_count = active_item_count;
            guard.mode = OverlayWatchMode::Disarmed;
            guard.last_edge_reveal = None;
            self.wake.notify_all();
        }
    }

    fn arm_edge(&self, active_item_count: u32, corner: String, display_id: String) {
        if let Ok(mut guard) = self.state.lock() {
            guard.active_item_count = active_item_count;
            guard.last_edge_reveal = None;
            guard.mode = if active_item_count > 0 {
                OverlayWatchMode::ArmedEdge {
                    corner,
                    display_id,
                    cooldown_until: Instant::now() + Duration::from_millis(450),
                }
            } else {
                OverlayWatchMode::Disarmed
            };
            self.wake.notify_all();
        }
    }

    fn update_armed_target(&self, corner: String, display_id: String) {
        if let Ok(mut guard) = self.state.lock() {
            if let OverlayWatchMode::ArmedEdge {
                corner: ref mut existing_corner,
                display_id: ref mut existing_display_id,
                ..
            } = guard.mode
            {
                *existing_corner = corner;
                *existing_display_id = display_id;
                self.wake.notify_all();
            }
        }
    }

    fn watch_expanded(
        &self,
        active_item_count: u32,
        pos: PhysicalPosition<i32>,
        size: PhysicalSize<u32>,
        scale: f64,
        edge_auto_hide_enabled: bool,
    ) {
        if let Ok(mut guard) = self.state.lock() {
            guard.active_item_count = active_item_count;
            if !edge_auto_hide_enabled || active_item_count == 0 {
                guard.mode = OverlayWatchMode::Disarmed;
                guard.last_edge_reveal = None;
                self.wake.notify_all();
                return;
            }
            let opened_by_edge = guard
                .last_edge_reveal
                .is_some_and(|at| at.elapsed() < Duration::from_secs(2));
            guard.mode = OverlayWatchMode::WatchExpanded {
                pos,
                size,
                scale,
                opened_by_edge,
                entered_once: opened_by_edge,
                grace_until: Instant::now() + Duration::from_millis(350),
                outside_since: None,
            };
            self.wake.notify_all();
        }
    }

    fn clear_edge_reveal_marker(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.last_edge_reveal = None;
        }
    }
}

static CAPTURE_HIDDEN_WINDOWS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
static CAPTURE_OVERLAY_OPENING: AtomicBool = AtomicBool::new(false);

struct CaptureOverlayOpeningGuard;

impl Drop for CaptureOverlayOpeningGuard {
    fn drop(&mut self) {
        CAPTURE_OVERLAY_OPENING.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct OverlayPresentationResult {
    visible_capacity: u32,
    max_height: u32,
    display_id: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DisplayInfo {
    id: String,
    name: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale_factor: f64,
    primary: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct VirtualDisplayBounds {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureOverlayOpenedPayload {
    displays: Vec<DisplayInfo>,
    bounds: VirtualDisplayBounds,
    frozen: bool,
    session_id: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CaptureRegion {
    display_id: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WindowTarget {
    window_id: String,
    title: String,
    region: CaptureRegion,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CaptureRequest {
    mode: String,
    display_id: Option<String>,
    region: Option<CaptureRegion>,
    window_id: Option<String>,
    save_folder: Option<String>,
    clipboard_mode: Option<String>,
    post_capture_action: Option<String>,
    overlay_corner: Option<String>,
    overlay_display_id: Option<String>,
    session_id: Option<String>,
    include_cursor: Option<bool>,
    capture_delay_ms: Option<u64>,
    history_limit: Option<usize>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShotHistoryEntry {
    id: String,
    created_at: String,
    mode: String,
    original_path: String,
    edited_path: Option<String>,
    thumbnail_path: Option<String>,
    width: u32,
    height: u32,
    display_name: String,
    region: CaptureRegion,
    annotations_count: u32,
    #[serde(default)]
    edit_revision: u64,
    #[serde(default)]
    annotations: Vec<ShotAnnotation>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ShotHistoryEvent {
    kind: String,
    entry: ShotHistoryEntry,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureResult {
    entry: ShotHistoryEntry,
    copied_image: bool,
    copied_path: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureUnavailable {
    code: String,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum EditorMode {
    #[serde(rename = "preview")]
    Preview,
    #[serde(rename = "edit")]
    #[default]
    Edit,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EditorShotRequestedPayload {
    id: String,
    mode: EditorMode,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnnotationPoint {
    x: f32,
    y: f32,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShotAnnotation {
    id: String,
    tool: String,
    color: String,
    stroke_width: Option<u32>,
    #[serde(default)]
    blur_pixel_size: Option<u32>,
    points: Vec<AnnotationPoint>,
    text: Option<String>,
    font_size: Option<u32>,
}

fn now_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis());
    let suffix: String = rand::rng()
        .sample_iter(&Alphanumeric)
        .take(8)
        .map(char::from)
        .collect();
    format!("{millis}-{suffix}")
}

fn now_isoish() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    format!("{secs}")
}

fn app_data_root(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|error| error.to_string())
}

fn history_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_data_root(app)?.join("history.json"))
}

fn settings_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_data_root(app)?.join("settings.json"))
}

fn shots_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app_data_root(app)?.join("shots"))
}

fn capture_root(app: &AppHandle, save_folder: Option<&str>) -> Result<PathBuf, String> {
    let Some(folder) = save_folder.map(str::trim).filter(|value| !value.is_empty()) else {
        return shots_dir(app);
    };
    validate_custom_save_folder(folder)
}

fn normalized_history_limit(limit: Option<usize>) -> usize {
    limit.unwrap_or(100).clamp(10, 1000)
}

fn shortcut_value_from_settings_json(contents: &str, key: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(contents).ok()?;
    value
        .get("shotSettings")
        .and_then(|settings| settings.get(key))
        .and_then(|shortcut| shortcut.as_str())
        .map(str::trim)
        .filter(|shortcut| !shortcut.is_empty())
        .map(ToOwned::to_owned)
}

fn shortcut_from_settings_json(contents: &str) -> Option<String> {
    shortcut_value_from_settings_json(contents, "shortcut")
}

fn overlay_shortcut_from_settings_json(contents: &str) -> Option<String> {
    shortcut_value_from_settings_json(contents, "overlayShortcut")
}

fn shortcut_from_settings_file(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .and_then(|contents| shortcut_from_settings_json(&contents))
}

fn overlay_shortcut_from_settings_file(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .and_then(|contents| overlay_shortcut_from_settings_json(&contents))
}

fn overlay_display_id_from_settings_json(contents: &str) -> String {
    shortcut_value_from_settings_json(contents, "overlayDisplayId")
        .unwrap_or_else(|| "primary".to_string())
}

fn overlay_display_id_from_settings_file(path: &Path) -> String {
    fs::read_to_string(path)
        .ok()
        .map(|contents| overlay_display_id_from_settings_json(&contents))
        .unwrap_or_else(|| "primary".to_string())
}

fn overlay_corner_from_settings_json(contents: &str) -> String {
    shortcut_value_from_settings_json(contents, "overlayCorner")
        .unwrap_or_else(|| "bottom-left".to_string())
}

fn overlay_corner_from_settings_file(path: &Path) -> String {
    fs::read_to_string(path)
        .ok()
        .map(|contents| overlay_corner_from_settings_json(&contents))
        .unwrap_or_else(|| "bottom-left".to_string())
}

fn overlay_visibility_mode_from_settings_json(contents: &str) -> String {
    match shortcut_value_from_settings_json(contents, "overlayVisibilityMode").as_deref() {
        Some("always-visible") => "always-visible".to_string(),
        Some("shortcut-only") => "shortcut-only".to_string(),
        _ => "edge-auto-hide".to_string(),
    }
}

fn overlay_visibility_mode_from_settings_file(path: &Path) -> String {
    fs::read_to_string(path)
        .ok()
        .map(|contents| overlay_visibility_mode_from_settings_json(&contents))
        .unwrap_or_else(|| "edge-auto-hide".to_string())
}

fn freeze_screen_from_settings_json(contents: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(contents) else {
        return true;
    };
    value
        .get("shotSettings")
        .and_then(|settings| settings.get("freezeScreenOnCapture"))
        .and_then(|flag| flag.as_bool())
        .unwrap_or(true)
}

fn freeze_screen_from_settings_file(path: &Path) -> bool {
    fs::read_to_string(path)
        .ok()
        .map(|contents| freeze_screen_from_settings_json(&contents))
        .unwrap_or(true)
}

fn capture_delay_ms_from_settings_json(contents: &str) -> u64 {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(contents) else {
        return 0;
    };
    value
        .get("shotSettings")
        .and_then(|settings| settings.get("captureDelayMs"))
        .and_then(|delay| delay.as_u64())
        .unwrap_or(0)
        .min(10_000)
}

fn capture_delay_ms_from_settings_file(path: &Path) -> u64 {
    fs::read_to_string(path)
        .ok()
        .map(|contents| capture_delay_ms_from_settings_json(&contents))
        .unwrap_or(0)
}

fn validate_custom_save_folder(folder: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(folder.trim());
    if path.as_os_str().is_empty() {
        return Err("Save folder is empty.".to_string());
    }
    if path.exists() && !path.is_dir() {
        return Err("Save folder points to a file, not a folder.".to_string());
    }
    fs::create_dir_all(&path)
        .map_err(|error| format!("Save folder could not be created: {error}"))?;
    path.canonicalize()
        .map_err(|error| format!("Save folder could not be resolved: {error}"))
}

fn display_path(path: &Path) -> String {
    let value = path.to_string_lossy().to_string();
    #[cfg(target_os = "windows")]
    {
        if let Some(stripped) = value.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{stripped}");
        }
        if let Some(stripped) = value.strip_prefix(r"\\?\") {
            return stripped.to_string();
        }
    }
    value
}

fn resolve_storage_folder(app: &AppHandle, save_folder: Option<&str>) -> Result<PathBuf, String> {
    let Some(folder) = save_folder.map(str::trim).filter(|value| !value.is_empty()) else {
        let path = shots_dir(app)?;
        fs::create_dir_all(&path)
            .map_err(|error| format!("Default save folder could not be created: {error}"))?;
        return Ok(path);
    };
    validate_custom_save_folder(folder)
}

fn remove_history_entry(entries: &mut Vec<ShotHistoryEntry>, id: &str) {
    entries.retain(|entry| entry.id != id);
}

fn remove_history_entries(
    entries: &mut Vec<ShotHistoryEntry>,
    ids: &[String],
) -> Vec<ShotHistoryEntry> {
    let removed = entries
        .iter()
        .filter(|entry| ids.iter().any(|id| id == &entry.id))
        .cloned()
        .collect::<Vec<_>>();
    entries.retain(|entry| !ids.iter().any(|id| id == &entry.id));
    removed
}

fn history_entry_file_paths(entry: &ShotHistoryEntry) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for value in [
        Some(entry.original_path.as_str()),
        entry.edited_path.as_deref(),
        entry.thumbnail_path.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if let Ok(path) = path_from_user_input(value) {
            if !paths.iter().any(|existing| existing == &path) {
                paths.push(path);
            }
        }
    }
    if let Ok(orig_path) = path_from_user_input(&entry.original_path) {
        if let Some(parent) = orig_path.parent() {
            let preview_dir = parent.join("_preview");
            let stem = orig_path
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or("atrisshot");
            for candidate in [
                preview_dir.join(format!("{stem}-thumb-{}.png", entry.id)),
                parent.join(format!("{stem}-thumb-{}.png", entry.id)),
                preview_dir.join(format!("{stem}-edited-{}-thumb-{}.png", entry.id, entry.id)),
                parent.join(format!("{stem}-edited-{}-thumb-{}.png", entry.id, entry.id)),
            ] {
                if !paths.iter().any(|existing| existing == &candidate) {
                    paths.push(candidate);
                }
            }
        }
    }
    paths
}

fn remove_history_entry_files_checked(entry: &ShotHistoryEntry) -> Result<(), String> {
    for path in history_entry_file_paths(entry) {
        remove_file_if_exists(&path)?;
    }
    Ok(())
}

fn prune_entries_to_limit(
    entries: &mut Vec<ShotHistoryEntry>,
    limit: usize,
) -> Vec<ShotHistoryEntry> {
    if entries.len() > limit {
        let excess = entries.split_off(limit);
        for entry in &excess {
            let _ = remove_history_entry_files_checked(entry);
        }
        excess
    } else {
        Vec::new()
    }
}

fn clear_history_entries(entries: &mut Vec<ShotHistoryEntry>) {
    entries.clear();
}

fn load_history_from_disk(app: &AppHandle) -> Vec<ShotHistoryEntry> {
    let Ok(path) = history_path(app) else {
        return Vec::new();
    };
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn persist_history(app: &AppHandle, entries: &[ShotHistoryEntry]) -> Result<(), String> {
    let path = history_path(app)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fs::write(
        path,
        serde_json::to_vec_pretty(entries).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())
}

fn capturable_screens() -> Result<Vec<Screen>, String> {
    Screen::all().map_err(|error| error.to_string())
}

fn displays() -> Result<Vec<DisplayInfo>, String> {
    let screens = capturable_screens()
        .map_err(|error| format!("No capturable display is available: {error}"))?;
    if screens.is_empty() {
        return Err("No capturable display is available.".to_string());
    }
    let has_primary = screens.iter().any(|screen| screen.display_info.is_primary);
    Ok(screens
        .into_iter()
        .enumerate()
        .map(|(index, screen)| {
            let info = screen.display_info;
            DisplayInfo {
                id: format!("capture-{}", info.id),
                primary: info.is_primary || (!has_primary && index == 0),
                name: format!("Display {}", index + 1),
                x: info.x,
                y: info.y,
                width: info.width,
                height: info.height,
                scale_factor: f64::from(info.scale_factor),
            }
        })
        .collect())
}

fn path_is_inside(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

fn virtual_display_bounds(displays: &[DisplayInfo]) -> Option<(i32, i32, u32, u32)> {
    if displays.is_empty() {
        return None;
    }
    let left = displays.iter().map(|display| display.x).min()?;
    let top = displays.iter().map(|display| display.y).min()?;
    let right = displays
        .iter()
        .map(|display| display.x + display.width as i32)
        .max()?;
    let bottom = displays
        .iter()
        .map(|display| display.y + display.height as i32)
        .max()?;
    Some((
        left,
        top,
        right.saturating_sub(left).max(1) as u32,
        bottom.saturating_sub(top).max(1) as u32,
    ))
}

#[cfg(target_os = "windows")]
fn capture_virtual_desktop_gdi(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> Result<RgbaImage, String> {
    use windows_sys::Win32::{
        Foundation::HWND,
        Graphics::Gdi::{
            BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
            SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
            HBITMAP, HDC, HGDIOBJ, SRCCOPY,
        },
    };

    if width == 0 || height == 0 || width > i32::MAX as u32 || height > i32::MAX as u32 {
        return Err("Capture dimensions must be positive and fit within Win32 limits.".to_string());
    }

    struct ScreenDcGuard(HDC);
    impl Drop for ScreenDcGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = ReleaseDC(std::ptr::null_mut() as HWND, self.0);
                }
            }
        }
    }

    struct MemDcGuard(HDC);
    impl Drop for MemDcGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = DeleteDC(self.0);
                }
            }
        }
    }

    struct BitmapGuard(HBITMAP);
    impl Drop for BitmapGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = DeleteObject(self.0 as HGDIOBJ);
                }
            }
        }
    }

    unsafe {
        let screen_dc = GetDC(std::ptr::null_mut());
        if screen_dc.is_null() {
            return Err("Failed to acquire screen device context.".to_string());
        }
        let _screen_dc = ScreenDcGuard(screen_dc);

        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            return Err("Failed to create compatible memory device context.".to_string());
        }
        let _mem_dc = MemDcGuard(mem_dc);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [std::mem::zeroed(); 1],
        };

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            screen_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if bitmap.is_null() || bits.is_null() {
            return Err("Failed to create DIB section for screen capture.".to_string());
        }
        let _bitmap = BitmapGuard(bitmap);

        let previous = SelectObject(mem_dc, bitmap as HGDIOBJ);
        let blt_ok = BitBlt(
            mem_dc,
            0,
            0,
            width as i32,
            height as i32,
            screen_dc,
            x,
            y,
            SRCCOPY | CAPTUREBLT,
        );
        if !previous.is_null() {
            let _ = SelectObject(mem_dc, previous);
        }
        if blt_ok == 0 {
            return Err("GDI BitBlt screen capture failed.".to_string());
        }

        let pixel_count = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| "Capture dimensions overflow.".to_string())?;
        let byte_count = pixel_count
            .checked_mul(4)
            .ok_or_else(|| "Capture buffer size overflow.".to_string())?;
        let bgra = std::slice::from_raw_parts(bits as *const u8, byte_count);
        let mut rgba = vec![0_u8; byte_count];
        for (src, dst) in bgra.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
        RgbaImage::from_raw(width, height, rgba)
            .ok_or_else(|| "Failed to construct RGBA image from GDI buffer.".to_string())
    }
}

fn capture_virtual_bounds_image(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> Result<RgbaImage, String> {
    #[cfg(target_os = "windows")]
    if let Ok(image) = capture_virtual_desktop_gdi(x, y, width, height) {
        return Ok(image);
    }
    let region = CaptureRegion {
        display_id: "virtual".to_string(),
        x,
        y,
        width,
        height,
    };
    capture_virtual_region_screens(&region)
}

fn crop_from_virtual_image(
    image: &RgbaImage,
    bounds: &VirtualDisplayBounds,
    region: &CaptureRegion,
) -> Result<RgbaImage, String> {
    let bounds_right = bounds.x.saturating_add(bounds.width as i32);
    let bounds_bottom = bounds.y.saturating_add(bounds.height as i32);
    let region_right = region.x.saturating_add(region.width as i32);
    let region_bottom = region.y.saturating_add(region.height as i32);
    let left = region.x.max(bounds.x);
    let top = region.y.max(bounds.y);
    let right = region_right.min(bounds_right);
    let bottom = region_bottom.min(bounds_bottom);
    if right <= left || bottom <= top {
        return Err(
            "The requested capture region is outside the frozen desktop snapshot.".to_string(),
        );
    }
    let mut output = RgbaImage::from_pixel(
        region.width.max(1),
        region.height.max(1),
        Rgba([0, 0, 0, 255]),
    );
    let copy_w = (right - left) as u32;
    let copy_h = (bottom - top) as u32;
    let src_x0 = (left - bounds.x) as u32;
    let src_y0 = (top - bounds.y) as u32;
    let dst_x0 = (left - region.x) as u32;
    let dst_y0 = (top - region.y) as u32;
    for dy in 0..copy_h {
        for dx in 0..copy_w {
            if src_x0 + dx < image.width() && src_y0 + dy < image.height() {
                output.put_pixel(
                    dst_x0 + dx,
                    dst_y0 + dy,
                    *image.get_pixel(src_x0 + dx, src_y0 + dy),
                );
            }
        }
    }
    Ok(output)
}

fn encode_frozen_preview_data_url(image: &RgbaImage) -> Result<String, String> {
    let width = image.width();
    let height = image.height();
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for pixel in image.pixels() {
        rgb.push(pixel[0]);
        rgb.push(pixel[1]);
        rgb.push(pixel[2]);
    }
    let mut buffer = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buffer, 88);
    encoder
        .encode(&rgb, width, height, image::ColorType::Rgb8)
        .map_err(|error| error.to_string())?;
    Ok(format!("data:image/jpeg;base64,{}", base64_encode(&buffer)))
}

fn capture_virtual_region(region: &CaptureRegion) -> Result<RgbaImage, String> {
    #[cfg(target_os = "windows")]
    if let Ok(image) = capture_virtual_desktop_gdi(
        region.x,
        region.y,
        region.width.max(1),
        region.height.max(1),
    ) {
        return Ok(image);
    }
    capture_virtual_region_screens(region)
}

fn capture_virtual_region_screens(region: &CaptureRegion) -> Result<RgbaImage, String> {
    let screens = capturable_screens()?;
    let mut output = RgbaImage::from_pixel(
        region.width.max(1),
        region.height.max(1),
        Rgba([0, 0, 0, 255]),
    );
    let requested_right = region.x.saturating_add(region.width as i32);
    let requested_bottom = region.y.saturating_add(region.height as i32);
    let mut captured = false;

    for screen in screens {
        let info = screen.display_info;
        let screen_right = info.x.saturating_add(info.width as i32);
        let screen_bottom = info.y.saturating_add(info.height as i32);
        let left = region.x.max(info.x);
        let top = region.y.max(info.y);
        let right = requested_right.min(screen_right);
        let bottom = requested_bottom.min(screen_bottom);
        if right <= left || bottom <= top {
            continue;
        }
        let part = screen
            .capture_area(
                left - info.x,
                top - info.y,
                (right - left) as u32,
                (bottom - top) as u32,
            )
            .map_err(|error| error.to_string())?;
        for y in 0..(bottom - top) as u32 {
            for x in 0..(right - left) as u32 {
                output.put_pixel(
                    (left - region.x) as u32 + x,
                    (top - region.y) as u32 + y,
                    *part.get_pixel(x, y),
                );
            }
        }
        captured = true;
    }

    if captured {
        Ok(output)
    } else {
        Err("The requested capture region is outside the available displays.".to_string())
    }
}

fn capture_hidden_windows_store() -> &'static Mutex<Vec<String>> {
    CAPTURE_HIDDEN_WINDOWS.get_or_init(|| Mutex::new(Vec::new()))
}

fn set_window_capture_exclusion(window: &tauri::WebviewWindow, exclude: bool) {
    let _ = (window, exclude);
    #[cfg(target_os = "windows")]
    if let Ok(hwnd) = window.hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
        };
        let affinity = if exclude {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        unsafe {
            let _ = SetWindowDisplayAffinity(hwnd.0 as _, affinity);
        }
    }
}

#[allow(dead_code)]
fn configure_capture_exclusion(app: &AppHandle) {
    for label in ["main", "editor", "overlay"] {
        if let Some(window) = app.get_webview_window(label) {
            set_window_capture_exclusion(&window, true);
        }
    }
}

fn clear_capture_exclusion(app: &AppHandle) {
    for label in ["main", "editor", "overlay", "capture"] {
        if let Some(window) = app.get_webview_window(label) {
            if window.is_visible().unwrap_or(false) {
                set_window_capture_exclusion(&window, false);
            }
        }
    }
}

fn flush_capture_compositor() {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::Graphics::Dwm::DwmFlush;
        let _ = DwmFlush();
    }
    thread::sleep(Duration::from_millis(24));
}

fn hide_window_native(window: &tauri::WebviewWindow) {
    let _ = window.hide();
    #[cfg(target_os = "windows")]
    if let Ok(hwnd) = window.hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
        unsafe {
            let _ = ShowWindow(hwnd.0 as _, SW_HIDE);
        }
    }
}

fn hide_overlay_window(window: &tauri::WebviewWindow) {
    let webview: &tauri::Webview = window.as_ref();
    let _ = webview.hide();
    hide_window_native(window);
}

fn hide_internal_windows_for_capture(app: &AppHandle) -> usize {
    let Ok(mut hidden_labels) = capture_hidden_windows_store().lock() else {
        return 0;
    };
    if !hidden_labels.is_empty() {
        return hidden_labels.len();
    }
    let mut newly_hidden = Vec::new();
    for label in ["main", "editor", "overlay"] {
        let Some(window) = app.get_webview_window(label) else {
            continue;
        };
        if window.is_visible().unwrap_or(false) {
            set_window_capture_exclusion(&window, true);
            if label == "overlay" {
                hide_overlay_window(&window);
            } else {
                hide_window_native(&window);
            }
            newly_hidden.push(label.to_string());
        }
    }
    let count = newly_hidden.len();
    *hidden_labels = newly_hidden;
    if count > 0 {
        flush_capture_compositor();
    }
    count
}

fn restore_internal_windows_after_capture(app: &AppHandle) {
    restore_internal_windows_after_capture_inner(app, true);
}

fn restore_internal_windows_after_capture_inner(app: &AppHandle, include_overlay: bool) {
    let labels = capture_hidden_windows_store()
        .lock()
        .map(|mut hidden_labels| std::mem::take(&mut *hidden_labels))
        .unwrap_or_default();
    let had_labels = !labels.is_empty();
    for label in labels {
        if !include_overlay && label == "overlay" {
            if let Some(window) = app.get_webview_window(&label) {
                set_window_capture_exclusion(&window, false);
            }
            continue;
        }
        if let Some(window) = app.get_webview_window(&label) {
            set_window_capture_exclusion(&window, false);
            if label == "overlay" || label == "editor" {
                let webview: &tauri::Webview = window.as_ref();
                let _ = webview.show();
            }
            #[cfg(target_os = "windows")]
            if label == "overlay" {
                if let Ok(hwnd) = window.hwnd() {
                    use windows_sys::Win32::UI::WindowsAndMessaging::{
                        ShowWindow, SW_SHOWNOACTIVATE,
                    };
                    unsafe {
                        let _ = ShowWindow(hwnd.0 as _, SW_SHOWNOACTIVATE);
                    }
                    continue;
                }
            }
            let _ = window.show();
        }
    }
    clear_capture_exclusion(app);
    if had_labels {
        flush_capture_compositor();
    }
}

#[cfg(target_os = "windows")]
fn cursor_position_native() -> Option<(i32, i32)> {
    use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) != 0 {
            Some((point.x, point.y))
        } else {
            None
        }
    }
}

#[cfg(target_os = "windows")]
fn is_any_mouse_button_down_native() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON,
    };
    unsafe {
        let left = (GetAsyncKeyState(i32::from(VK_LBUTTON)) as u16 & 0x8000) != 0;
        let right = (GetAsyncKeyState(i32::from(VK_RBUTTON)) as u16 & 0x8000) != 0;
        left || right
    }
}

#[cfg(not(target_os = "windows"))]
fn is_any_mouse_button_down_native() -> bool {
    false
}

fn cursor_position_for_app(app: &AppHandle) -> Option<(i32, i32)> {
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        cursor_position_native()
    }
    #[cfg(not(target_os = "windows"))]
    {
        app.cursor_position()
            .ok()
            .map(|pos| (pos.x.round() as i32, pos.y.round() as i32))
    }
}

#[cfg(not(target_os = "windows"))]
fn cursor_position_native() -> Option<(i32, i32)> {
    None
}

fn window_target_at_point_from_snapshot(
    windows: &[WindowTarget],
    x: i32,
    y: i32,
) -> Option<WindowTarget> {
    windows
        .iter()
        .find(|target| {
            let r = &target.region;
            x >= r.x
                && x < r.x.saturating_add(r.width as i32)
                && y >= r.y
                && y < r.y.saturating_add(r.height as i32)
        })
        .cloned()
}

#[cfg(target_os = "windows")]
fn snapshot_visible_windows_native() -> Vec<WindowTarget> {
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, RECT},
        Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS},
        UI::WindowsAndMessaging::{
            EnumWindows, GetWindow, GetWindowLongW, GetWindowTextLengthW, GetWindowTextW,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, GWL_EXSTYLE, GW_OWNER,
            WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
        },
    };

    struct CollectState {
        process_id: u32,
        windows: Vec<WindowTarget>,
    }

    unsafe fn title(hwnd: HWND) -> String {
        let length = GetWindowTextLengthW(hwnd);
        if length <= 0 {
            return String::new();
        }
        let mut buffer = vec![0_u16; length as usize + 1];
        let read = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        if read <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buffer[..read as usize])
    }

    unsafe fn frame_bounds(hwnd: HWND) -> Option<RECT> {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut rect as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        ) == 0
        {
            Some(rect)
        } else {
            None
        }
    }

    unsafe extern "system" fn visit(hwnd: HWND, parameter: LPARAM) -> i32 {
        let state = &mut *(parameter as *mut CollectState);
        if hwnd.is_null() || IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }
        let mut process_id = 0_u32;
        GetWindowThreadProcessId(hwnd, &mut process_id);
        if process_id == 0 || process_id == state.process_id {
            return 1;
        }
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if style & WS_EX_TOOLWINDOW != 0 && style & WS_EX_APPWINDOW == 0 {
            return 1;
        }
        let mut cloaked = 0_u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&mut cloaked as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        ) == 0
            && cloaked != 0
        {
            return 1;
        }
        let Some(rect) = frame_bounds(hwnd) else {
            return 1;
        };
        let width = rect.right.saturating_sub(rect.left);
        let height = rect.bottom.saturating_sub(rect.top);
        if width < 32 || height < 32 || !GetWindow(hwnd, GW_OWNER).is_null() {
            return 1;
        }
        state.windows.push(WindowTarget {
            window_id: (hwnd as usize).to_string(),
            title: title(hwnd),
            region: CaptureRegion {
                display_id: "clicked-window".to_string(),
                x: rect.left,
                y: rect.top,
                width: width as u32,
                height: height as u32,
            },
        });
        1
    }

    unsafe {
        let mut state = CollectState {
            process_id: std::process::id(),
            windows: Vec::new(),
        };
        let _ = EnumWindows(Some(visit), (&mut state as *mut CollectState) as isize);
        state.windows
    }
}

#[cfg(not(target_os = "windows"))]
fn snapshot_visible_windows_native() -> Vec<WindowTarget> {
    Vec::new()
}

fn window_target_at_cursor_native() -> Option<WindowTarget> {
    let (x, y) = cursor_position_native()?;
    let windows = snapshot_visible_windows_native();
    window_target_at_point_from_snapshot(&windows, x, y)
}

fn copy_image_to_clipboard(width: u32, height: u32, bytes: Vec<u8>) -> Result<(), String> {
    let mut clipboard = Clipboard::new().map_err(|error| error.to_string())?;
    clipboard
        .set_image(ImageData {
            width: width as usize,
            height: height as usize,
            bytes: Cow::Owned(bytes),
        })
        .map_err(|error| error.to_string())
}

fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard = Clipboard::new().map_err(|error| error.to_string())?;
    clipboard
        .set_text(text.to_string())
        .map_err(|error| error.to_string())
}

fn existing_path_from_user_input(path: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(path.trim());
    if path.as_os_str().is_empty() {
        return Err("Shot path is empty.".to_string());
    }
    if !path.exists() {
        return Err("Shot file does not exist.".to_string());
    }
    Ok(path)
}

fn path_from_user_input(path: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(path.trim());
    if path.as_os_str().is_empty() {
        return Err("Shot path is empty.".to_string());
    }
    Ok(path)
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = *chunk.get(1).unwrap_or(&0);
        let third = *chunk.get(2).unwrap_or(&0);
        encoded.push(TABLE[(first >> 2) as usize] as char);
        encoded.push(TABLE[(((first & 0b0000_0011) << 4) | (second >> 4)) as usize] as char);
        if chunk.len() > 1 {
            encoded.push(TABLE[(((second & 0b0000_1111) << 2) | (third >> 6)) as usize] as char);
        } else {
            encoded.push('=');
        }
        if chunk.len() > 2 {
            encoded.push(TABLE[(third & 0b0011_1111) as usize] as char);
        } else {
            encoded.push('=');
        }
    }
    encoded
}

fn remove_file_if_exists(path: &Path) -> Result<(), String> {
    if path.exists() {
        fs::remove_file(path).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn remove_dir_if_exists(path: &Path) -> Result<(), String> {
    if path.exists() {
        fs::remove_dir_all(path).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn reveal_path(path: &Path) -> Result<(), String> {
    Command::new("explorer")
        .arg(format!("/select,{}", path.to_string_lossy()))
        .spawn()
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn open_folder(path: &Path) -> Result<(), String> {
    Command::new("explorer")
        .arg(path)
        .spawn()
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn reveal_path(path: &Path) -> Result<(), String> {
    Command::new("open")
        .arg("-R")
        .arg(path)
        .spawn()
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn open_folder(path: &Path) -> Result<(), String> {
    Command::new("open")
        .arg(path)
        .spawn()
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn reveal_path(path: &Path) -> Result<(), String> {
    let target = path.parent().unwrap_or(path);
    Command::new("xdg-open")
        .arg(target)
        .spawn()
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn open_folder(path: &Path) -> Result<(), String> {
    Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn parse_color(value: &str, alpha: u8) -> Rgba<u8> {
    let hex = value.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return Rgba([14, 165, 233, alpha]);
    }
    let red = u8::from_str_radix(&hex[0..2], 16).unwrap_or(14);
    let green = u8::from_str_radix(&hex[2..4], 16).unwrap_or(165);
    let blue = u8::from_str_radix(&hex[4..6], 16).unwrap_or(233);
    Rgba([red, green, blue, alpha])
}

fn blend_pixel(image: &mut RgbaImage, x: i32, y: i32, color: Rgba<u8>) {
    if x < 0 || y < 0 || x >= image.width() as i32 || y >= image.height() as i32 {
        return;
    }
    let pixel = image.get_pixel_mut(x as u32, y as u32);
    let alpha = color[3] as f32 / 255.0;
    for channel in 0..3 {
        pixel[channel] =
            ((color[channel] as f32 * alpha) + (pixel[channel] as f32 * (1.0 - alpha))) as u8;
    }
    pixel[3] = 255;
}

fn draw_thick_point(image: &mut RgbaImage, x: i32, y: i32, color: Rgba<u8>, radius: i32) {
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if dx * dx + dy * dy <= radius * radius {
                blend_pixel(image, x + dx, y + dy, color);
            }
        }
    }
}

fn draw_line(
    image: &mut RgbaImage,
    start: &AnnotationPoint,
    end: &AnnotationPoint,
    color: Rgba<u8>,
    stroke_width: u32,
) {
    let mut x0 = start.x.round() as i32;
    let mut y0 = start.y.round() as i32;
    let x1 = end.x.round() as i32;
    let y1 = end.y.round() as i32;
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut error = dx + dy;
    let radius = (stroke_width.max(1) as i32) / 2;
    loop {
        draw_thick_point(image, x0, y0, color, radius.max(1));
        if x0 == x1 && y0 == y1 {
            break;
        }
        let twice = 2 * error;
        if twice >= dy {
            error += dy;
            x0 += sx;
        }
        if twice <= dx {
            error += dx;
            y0 += sy;
        }
    }
}

fn point_in_triangle(
    point: (f32, f32),
    first: (f32, f32),
    second: (f32, f32),
    third: (f32, f32),
) -> bool {
    let sign = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
        (a.0 - c.0) * (b.1 - c.1) - (b.0 - c.0) * (a.1 - c.1)
    };
    let first_sign = sign(point, first, second);
    let second_sign = sign(point, second, third);
    let third_sign = sign(point, third, first);
    let has_negative = first_sign < 0.0 || second_sign < 0.0 || third_sign < 0.0;
    let has_positive = first_sign > 0.0 || second_sign > 0.0 || third_sign > 0.0;
    !(has_negative && has_positive)
}

fn draw_filled_triangle(
    image: &mut RgbaImage,
    tip: (f32, f32),
    first_corner: (f32, f32),
    second_corner: (f32, f32),
    color: Rgba<u8>,
) {
    let min_x = tip.0.min(first_corner.0).min(second_corner.0).floor() as i32;
    let max_x = tip.0.max(first_corner.0).max(second_corner.0).ceil() as i32;
    let min_y = tip.1.min(first_corner.1).min(second_corner.1).floor() as i32;
    let max_y = tip.1.max(first_corner.1).max(second_corner.1).ceil() as i32;

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            if point_in_triangle(
                (x as f32 + 0.5, y as f32 + 0.5),
                tip,
                first_corner,
                second_corner,
            ) {
                blend_pixel(image, x, y, color);
            }
        }
    }
}

fn draw_arrow(
    image: &mut RgbaImage,
    start: &AnnotationPoint,
    end: &AnnotationPoint,
    color: Rgba<u8>,
    stroke_width: u32,
) {
    draw_line(image, start, end, color, stroke_width);
    let delta_x = end.x - start.x;
    let delta_y = end.y - start.y;
    let distance = delta_x.hypot(delta_y);
    if distance < 1.0 {
        return;
    }

    let unit_x = delta_x / distance;
    let unit_y = delta_y / distance;
    let head_length = (18.0 + stroke_width as f32 * 2.0).min(distance * 0.45);
    let base_x = end.x - unit_x * head_length;
    let base_y = end.y - unit_y * head_length;
    let half_width = head_length * 0.45;
    let perpendicular_x = -unit_y * half_width;
    let perpendicular_y = unit_x * half_width;

    draw_filled_triangle(
        image,
        (end.x, end.y),
        (base_x + perpendicular_x, base_y + perpendicular_y),
        (base_x - perpendicular_x, base_y - perpendicular_y),
        color,
    );
}

fn draw_rect(
    image: &mut RgbaImage,
    start: &AnnotationPoint,
    end: &AnnotationPoint,
    color: Rgba<u8>,
    stroke_width: u32,
) {
    let left = start.x.min(end.x);
    let right = start.x.max(end.x);
    let top = start.y.min(end.y);
    let bottom = start.y.max(end.y);
    let top_left = AnnotationPoint { x: left, y: top };
    let top_right = AnnotationPoint { x: right, y: top };
    let bottom_left = AnnotationPoint { x: left, y: bottom };
    let bottom_right = AnnotationPoint {
        x: right,
        y: bottom,
    };
    draw_line(image, &top_left, &top_right, color, stroke_width);
    draw_line(image, &top_right, &bottom_right, color, stroke_width);
    draw_line(image, &bottom_right, &bottom_left, color, stroke_width);
    draw_line(image, &bottom_left, &top_left, color, stroke_width);
}

fn draw_ellipse(
    image: &mut RgbaImage,
    start: &AnnotationPoint,
    end: &AnnotationPoint,
    color: Rgba<u8>,
    stroke_width: u32,
) {
    let left = start.x.min(end.x);
    let right = start.x.max(end.x);
    let top = start.y.min(end.y);
    let bottom = start.y.max(end.y);
    let radius_x = ((right - left) / 2.0).max(1.0);
    let radius_y = ((bottom - top) / 2.0).max(1.0);
    let center_x = left + radius_x;
    let center_y = top + radius_y;
    let circumference = std::f32::consts::TAU * radius_x.max(radius_y);
    let steps = circumference.max(48.0).round() as u32;
    let mut previous: Option<AnnotationPoint> = None;

    for step in 0..=steps {
        let angle = std::f32::consts::TAU * (step as f32 / steps as f32);
        let point = AnnotationPoint {
            x: center_x + radius_x * angle.cos(),
            y: center_y + radius_y * angle.sin(),
        };
        if let Some(previous_point) = previous {
            draw_line(image, &previous_point, &point, color, stroke_width);
        }
        previous = Some(point);
    }
}

fn pixelate_region(
    image: &mut RgbaImage,
    start: &AnnotationPoint,
    end: &AnnotationPoint,
    stroke_width: u32,
) {
    let left = start.x.min(end.x).max(0.0) as u32;
    let top = start.y.min(end.y).max(0.0) as u32;
    let right = start.x.max(end.x).min(image.width() as f32) as u32;
    let bottom = start.y.max(end.y).min(image.height() as f32) as u32;
    let block = stroke_width.clamp(4, 48);
    let mut y = top;
    while y < bottom {
        let mut x = left;
        while x < right {
            let max_x = (x + block).min(right);
            let max_y = (y + block).min(bottom);
            let mut sum = [0_u32; 4];
            let mut count = 0_u32;
            for py in y..max_y {
                for px in x..max_x {
                    let pixel = image.get_pixel(px, py);
                    for channel in 0..4 {
                        sum[channel] += pixel[channel] as u32;
                    }
                    count += 1;
                }
            }
            if let (Some(red), Some(green), Some(blue), Some(alpha)) = (
                sum[0].checked_div(count),
                sum[1].checked_div(count),
                sum[2].checked_div(count),
                sum[3].checked_div(count),
            ) {
                let color = Rgba([red as u8, green as u8, blue as u8, alpha as u8]);
                for py in y..max_y {
                    for px in x..max_x {
                        image.put_pixel(px, py, color);
                    }
                }
            }
            x += block;
        }
        y += block;
    }
}

fn draw_text(
    image: &mut RgbaImage,
    origin: &AnnotationPoint,
    max_width: f32,
    max_height: f32,
    text: &str,
    color: Rgba<u8>,
    font_size: u32,
) {
    let font_size = font_size.clamp(12, 64) as f32;
    let font = FontArc::try_from_slice(ANNOTATION_FONT_BYTES)
        .expect("bundled annotation font must be valid");
    let scaled = font.as_scaled(PxScale::from(font_size));
    let origin_x = origin.x;
    let right = origin_x + max_width.max(font_size * 2.5);
    let bottom = origin.y + max_height.max(font_size * 1.35);
    let line_height = font_size * 1.35;
    let mut x = origin_x;
    let mut baseline = origin.y + font_size;

    for character in text.chars().take(300) {
        if character == '\n' {
            x = origin_x;
            baseline += line_height;
            continue;
        }

        let glyph_id = scaled.glyph_id(character);
        let advance = scaled.h_advance(glyph_id);
        if x > origin_x && x + advance > right {
            x = origin_x;
            baseline += line_height;
        }

        let glyph = glyph_id.with_scale_and_position(font_size, point(x, baseline));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|glyph_x, glyph_y, coverage| {
                let pixel_x = bounds.min.x.floor() as i32 + glyph_x as i32;
                let pixel_y = bounds.min.y.floor() as i32 + glyph_y as i32;
                if (pixel_x as f32) < origin_x
                    || (pixel_x as f32) >= right
                    || (pixel_y as f32) < origin.y
                    || (pixel_y as f32) >= bottom
                {
                    return;
                }
                let mut glyph_color = color;
                glyph_color[3] = (f32::from(color[3]) * coverage).round() as u8;
                blend_pixel(image, pixel_x, pixel_y, glyph_color);
            });
        }
        x += advance;
        if x >= right {
            x = origin_x;
            baseline += line_height;
        }
        if baseline > bottom + line_height {
            break;
        }
    }
}

fn render_annotations(
    original_path: &Path,
    edited_path: &Path,
    annotations: &[ShotAnnotation],
) -> Result<(), String> {
    let mut image = image::open(original_path)
        .map_err(|error| error.to_string())?
        .to_rgba8();
    for annotation in annotations {
        let Some(start) = annotation.points.first() else {
            continue;
        };
        let end = annotation.points.get(1).unwrap_or(start);
        let stroke_width = annotation.stroke_width.unwrap_or(3).max(1);
        let color = parse_color(&annotation.color, 245);
        match annotation.tool.as_str() {
            "rectangle" => draw_rect(&mut image, start, end, color, stroke_width),
            "ellipse" => draw_ellipse(&mut image, start, end, color, stroke_width),
            "line" => draw_line(&mut image, start, end, color, stroke_width),
            "arrow" => draw_arrow(&mut image, start, end, color, stroke_width),
            "pen" => {
                for pair in annotation.points.windows(2) {
                    draw_line(&mut image, &pair[0], &pair[1], color, stroke_width);
                }
            }
            "blur" => pixelate_region(
                &mut image,
                start,
                end,
                annotation.blur_pixel_size.unwrap_or(stroke_width),
            ),
            "text" => {
                let text = annotation.text.as_deref().unwrap_or("").trim();
                if !text.is_empty() {
                    let origin = AnnotationPoint {
                        x: start.x.min(end.x),
                        y: start.y.min(end.y),
                    };
                    draw_text(
                        &mut image,
                        &origin,
                        (end.x - start.x).abs().max(40.0),
                        (end.y - start.y).abs().max(32.0),
                        text,
                        color,
                        annotation.font_size.unwrap_or(24).clamp(12, 64),
                    );
                }
            }
            _ => draw_rect(&mut image, start, end, color, stroke_width),
        }
    }
    if let Some(parent) = edited_path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    image.save(edited_path).map_err(|error| error.to_string())
}

fn edited_path_for(original_path: &Path, id: &str) -> PathBuf {
    let parent = original_path.parent().unwrap_or_else(|| Path::new(""));
    let stem = original_path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("atrisshot");
    parent.join(format!("{stem}-edited-{id}.png"))
}

fn thumbnail_path_for(image_path: &Path, id: &str) -> PathBuf {
    let parent = image_path.parent().unwrap_or_else(|| Path::new(""));
    let stem = image_path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("atrisshot");
    parent
        .join("_preview")
        .join(format!("{stem}-thumb-{id}.png"))
}

fn write_thumbnail(image_path: &Path, id: &str) -> Result<PathBuf, String> {
    let thumbnail_path = thumbnail_path_for(image_path, id);
    let image = image::open(image_path).map_err(|error| error.to_string())?;
    let thumbnail = image.thumbnail(480, 270);
    if let Some(parent) = thumbnail_path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    thumbnail
        .save(&thumbnail_path)
        .map_err(|error| error.to_string())?;
    Ok(thumbnail_path)
}

#[tauri::command]
fn list_displays(_app: AppHandle) -> Vec<DisplayInfo> {
    displays().unwrap_or_default()
}

#[tauri::command]
fn list_shot_history(
    app: AppHandle,
    store: State<'_, ShotStore>,
) -> Result<Vec<ShotHistoryEntry>, String> {
    let mut entries = store
        .entries
        .lock()
        .map_err(|_| "Shot history state is unavailable.".to_string())?;
    if entries.is_empty() {
        *entries = load_history_from_disk(&app);
    }
    Ok(entries.clone())
}

fn overlay_stack_count_from_store(store: &ShotStore) -> u32 {
    store
        .entries
        .lock()
        .ok()
        .map(|entries| entries.len() as u32)
        .unwrap_or(1)
        .max(1)
}

fn record_captured_entry_in_store(
    store: &ShotStore,
    entry: ShotHistoryEntry,
    limit: usize,
    initial_disk_entries: Option<Vec<ShotHistoryEntry>>,
) -> Result<(Vec<ShotHistoryEntry>, Vec<ShotHistoryEntry>, u32), String> {
    let mut entries = store
        .entries
        .lock()
        .map_err(|_| "Shot history state is unavailable.".to_string())?;
    if entries.is_empty() {
        if let Some(disk_entries) = initial_disk_entries {
            *entries = disk_entries;
        }
    }
    entries.insert(0, entry);
    let pruned = prune_entries_to_limit(&mut entries, limit);
    let snapshot = entries.clone();
    let overlay_count = (snapshot.len() as u32).max(1);
    Ok((snapshot, pruned, overlay_count))
}

#[tauri::command]
fn capture_shot(
    app: AppHandle,
    store: State<'_, ShotStore>,
    frozen_state: State<'_, FrozenCaptureState>,
    access: State<'_, auth::AccessGate>,
    request: CaptureRequest,
) -> Result<CaptureResult, String> {
    access.require_access()?;
    let requested_session_id = request.session_id.as_deref();
    let frozen_windows = requested_session_id.and_then(|req_id| {
        frozen_state.0.lock().ok().and_then(|slot| {
            slot.as_ref()
                .filter(|session| session.session_id == req_id)
                .map(|session| session.windows.clone())
        })
    });

    let all_displays = displays()?;
    let requested_display = request
        .display_id
        .as_ref()
        .and_then(|id| all_displays.iter().find(|candidate| &candidate.id == id))
        .cloned();
    let mut window_title = None;
    let region = if request.mode == "window" {
        let target = if let Some(windows) = frozen_windows.as_ref() {
            if let Some(window_id) = request.window_id.as_deref() {
                windows
                    .iter()
                    .find(|candidate| candidate.window_id == window_id)
                    .cloned()
                    .or_else(|| {
                        cursor_position_native()
                            .and_then(|(x, y)| window_target_at_point_from_snapshot(windows, x, y))
                    })
            } else {
                cursor_position_native()
                    .and_then(|(x, y)| window_target_at_point_from_snapshot(windows, x, y))
            }
        } else {
            window_target_at_cursor_native()
        }
        .ok_or_else(|| "No visible application window is under the cursor.".to_string())?;
        if request
            .window_id
            .as_deref()
            .is_some_and(|window_id| window_id != target.window_id)
        {
            return Err("The selected application window changed before capture.".to_string());
        }
        window_title = Some(target.title);
        target.region
    } else {
        request.region.unwrap_or_else(|| {
            let display = requested_display
                .clone()
                .or_else(|| all_displays.first().cloned())
                .unwrap_or(DisplayInfo {
                    id: "display-1".to_string(),
                    name: "Display 1".to_string(),
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                    scale_factor: 1.0,
                    primary: true,
                });
            CaptureRegion {
                display_id: display.id,
                x: display.x,
                y: display.y,
                width: display.width,
                height: display.height,
            }
        })
    };
    let display = requested_display
        .or_else(|| {
            let center_x = region.x + region.width as i32 / 2;
            let center_y = region.y + region.height as i32 / 2;
            all_displays
                .iter()
                .find(|candidate| {
                    center_x >= candidate.x
                        && center_x < candidate.x + candidate.width as i32
                        && center_y >= candidate.y
                        && center_y < candidate.y + candidate.height as i32
                })
                .cloned()
        })
        .or_else(|| all_displays.first().cloned())
        .ok_or("No display is available for capture.")?;
    let id = now_id();
    let root = capture_root(&app, request.save_folder.as_deref())?;
    fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    let path = root.join(format!("atrisshot-{id}.png"));
    if request
        .save_folder
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .is_empty()
        && !path_is_inside(&path, &app_data_root(&app)?)
    {
        return Err("Shot path must stay inside the AtrisShot data directory.".to_string());
    }
    let captured_region = region.clone();

    let frozen_session = requested_session_id.and_then(|req_id| {
        frozen_state.0.lock().ok().and_then(|mut slot| {
            if slot
                .as_ref()
                .is_some_and(|session| session.session_id == req_id)
            {
                slot.take()
            } else {
                None
            }
        })
    });

    let _include_cursor = request.include_cursor.unwrap_or(false);
    hide_capture_overlay_window(&app);

    let image_result = if let Some(frozen) = frozen_session {
        crop_from_virtual_image(&frozen.image, &frozen.bounds, &captured_region)
    } else {
        flush_capture_compositor();
        thread::sleep(Duration::from_millis(
            request.capture_delay_ms.unwrap_or(0).min(10_000),
        ));
        capture_virtual_region(&captured_region)
    };
    let image = match image_result {
        Ok(image) => {
            restore_internal_windows_after_capture_inner(&app, false);
            image
        }
        Err(error) => {
            restore_internal_windows_after_capture(&app);
            let _ = app.emit(
                "capture-unavailable",
                CaptureUnavailable {
                    code: "capture-failed".to_string(),
                },
            );
            restore_main_window(&app);
            return Err(error);
        }
    };
    image.save(&path).map_err(|error| error.to_string())?;
    let clipboard_mode = request.clipboard_mode.as_deref().unwrap_or("off");
    let mut copied_image = false;
    let mut copied_path = false;
    if clipboard_mode == "image" {
        copied_image =
            copy_image_to_clipboard(image.width(), image.height(), image.as_raw().clone()).is_ok();
    } else if clipboard_mode == "path" {
        copied_path = copy_text_to_clipboard(&display_path(&path)).is_ok();
    }
    let thumbnail_path = write_thumbnail(&path, &id).ok();
    let entry = ShotHistoryEntry {
        id,
        created_at: now_isoish(),
        mode: request.mode,
        original_path: display_path(&path),
        edited_path: None,
        thumbnail_path: thumbnail_path.map(|path| display_path(&path)),
        width: image.width(),
        height: image.height(),
        display_name: window_title.unwrap_or(display.name),
        region: captured_region,
        annotations_count: 0,
        edit_revision: 0,
        annotations: Vec::new(),
    };
    let disk_entries = if store
        .entries
        .lock()
        .map_err(|_| "Shot history state is unavailable.".to_string())?
        .is_empty()
    {
        Some(load_history_from_disk(&app))
    } else {
        None
    };
    let limit = normalized_history_limit(request.history_limit);
    let (persisted_entries, pruned, _) =
        record_captured_entry_in_store(&store, entry.clone(), limit, disk_entries)?;
    persist_history(&app, &persisted_entries)?;
    for p in &pruned {
        let _ = app.emit("shot-deleted", serde_json::json!({ "id": p.id }));
    }
    let _ = app.emit(
        "shot-captured",
        ShotHistoryEvent {
            kind: "created".to_string(),
            entry: entry.clone(),
        },
    );
    match request
        .post_capture_action
        .as_deref()
        .unwrap_or("corner-overlay")
    {
        "open-editor" => open_editor_window(app.clone(), entry.id.clone(), None),
        "save-silently" => {}
        _ => show_overlay(
            app.clone(),
            request.overlay_corner.clone(),
            request.overlay_display_id.clone(),
        ),
    }
    Ok(CaptureResult {
        entry,
        copied_image,
        copied_path,
    })
}

#[tauri::command]
fn delete_shot(
    app: AppHandle,
    store: State<'_, ShotStore>,
    id: String,
) -> Result<Vec<ShotHistoryEntry>, String> {
    let mut entry_to_remove = None;
    let mut entries = store
        .entries
        .lock()
        .map_err(|_| "Shot history state is unavailable.".to_string())?;
    if entries.is_empty() {
        *entries = load_history_from_disk(&app);
    }
    if let Some(entry) = entries.iter().find(|entry| entry.id == id) {
        entry_to_remove = Some(entry.clone());
    }
    if let Some(entry) = &entry_to_remove {
        remove_history_entry_files_checked(entry)?;
    }
    remove_history_entry(&mut entries, &id);
    persist_history(&app, &entries)?;
    let remaining = entries.clone();
    drop(entries);
    let _ = app.emit("shot-deleted", serde_json::json!({ "id": id }));
    Ok(remaining)
}

#[tauri::command]
fn delete_shots(
    app: AppHandle,
    store: State<'_, ShotStore>,
    ids: Vec<String>,
) -> Result<Vec<ShotHistoryEntry>, String> {
    let mut entries = store
        .entries
        .lock()
        .map_err(|_| "Shot history state is unavailable.".to_string())?;
    if entries.is_empty() {
        *entries = load_history_from_disk(&app);
    }
    let requested = entries
        .iter()
        .filter(|entry| ids.iter().any(|id| id == &entry.id))
        .cloned()
        .collect::<Vec<_>>();
    for entry in &requested {
        remove_history_entry_files_checked(entry)?;
    }
    let removed = remove_history_entries(&mut entries, &ids);
    persist_history(&app, &entries)?;
    let remaining = entries.clone();
    drop(entries);
    if removed.len() != requested.len() {
        return Err("Shot history changed during deletion.".to_string());
    }
    for id in &ids {
        let _ = app.emit("shot-deleted", serde_json::json!({ "id": id }));
    }
    Ok(remaining)
}

#[tauri::command]
fn clear_shot_history(
    app: AppHandle,
    store: State<'_, ShotStore>,
) -> Result<Vec<ShotHistoryEntry>, String> {
    let mut entries = store
        .entries
        .lock()
        .map_err(|_| "Shot history state is unavailable.".to_string())?;
    if entries.is_empty() {
        *entries = load_history_from_disk(&app);
    }
    let removed = entries.clone();
    for entry in &removed {
        remove_history_entry_files_checked(entry)?;
    }
    clear_history_entries(&mut entries);
    persist_history(&app, &entries)?;
    let remaining = entries.clone();
    drop(entries);
    let _ = app.emit("shot-history-cleared", ());
    Ok(remaining)
}

#[tauri::command]
fn prune_shot_history(
    app: AppHandle,
    store: State<'_, ShotStore>,
    limit: usize,
) -> Result<Vec<ShotHistoryEntry>, String> {
    let mut entries = store
        .entries
        .lock()
        .map_err(|_| "Shot history state is unavailable.".to_string())?;
    if entries.is_empty() {
        *entries = load_history_from_disk(&app);
    }
    let norm_limit = normalized_history_limit(Some(limit));
    let pruned = prune_entries_to_limit(&mut entries, norm_limit);
    persist_history(&app, &entries)?;
    let remaining = entries.clone();
    drop(entries);
    for p in &pruned {
        let _ = app.emit("shot-deleted", serde_json::json!({ "id": p.id }));
    }
    Ok(remaining)
}

#[tauri::command]
fn latest_shot(
    app: AppHandle,
    store: State<'_, ShotStore>,
) -> Result<Option<ShotHistoryEntry>, String> {
    let mut entries = store
        .entries
        .lock()
        .map_err(|_| "Shot history state is unavailable.".to_string())?;
    if entries.is_empty() {
        *entries = load_history_from_disk(&app);
    }
    Ok(entries.first().cloned())
}

#[tauri::command]
fn apply_annotations(
    app: AppHandle,
    store: State<'_, ShotStore>,
    id: String,
    annotations_json: String,
) -> Result<ShotHistoryEntry, String> {
    let annotations = serde_json::from_str::<Vec<ShotAnnotation>>(&annotations_json)
        .map_err(|error| format!("Annotation payload could not be read: {error}"))?;
    let annotations_count = annotations.len() as u32;
    let mut entries = store
        .entries
        .lock()
        .map_err(|_| "Shot history state is unavailable.".to_string())?;
    if entries.is_empty() {
        *entries = load_history_from_disk(&app);
    }
    let entry = entries
        .iter_mut()
        .find(|entry| entry.id == id)
        .ok_or("Shot entry was not found.")?;
    let original_path = PathBuf::from(&entry.original_path);
    let edited_path = edited_path_for(&original_path, &entry.id);
    render_annotations(&original_path, &edited_path, &annotations)?;
    let old_thumbnail = entry
        .thumbnail_path
        .as_deref()
        .and_then(|p| path_from_user_input(p).ok());
    let thumbnail_path = write_thumbnail(&edited_path, &entry.id).ok();
    if let Some(old_p) = old_thumbnail {
        if thumbnail_path.as_ref().map(|p| p != &old_p).unwrap_or(true) {
            let _ = remove_file_if_exists(&old_p);
        }
    }
    entry.annotations_count = annotations_count;
    entry.edit_revision = entry.edit_revision.saturating_add(1);
    entry.annotations = annotations;
    entry.edited_path = Some(display_path(&edited_path));
    entry.thumbnail_path = thumbnail_path.map(|path| display_path(&path));
    let next = entry.clone();
    persist_history(&app, &entries)?;
    drop(entries);
    let _ = app.emit(
        "shot-captured",
        ShotHistoryEvent {
            kind: "updated".to_string(),
            entry: next.clone(),
        },
    );
    Ok(next)
}

#[tauri::command]
fn reveal_shot(path: String) -> Result<(), String> {
    let path = existing_path_from_user_input(&path)?;
    reveal_path(&path)
}

#[tauri::command]
fn copy_shot_path(path: String) -> Result<(), String> {
    let path = path_from_user_input(&path)?;
    copy_text_to_clipboard(&display_path(&path))
}

#[tauri::command]
fn copy_shot_image(app: AppHandle, store: State<'_, ShotStore>, id: String) -> Result<(), String> {
    let mut entries = store
        .entries
        .lock()
        .map_err(|_| "Shot history state is unavailable.".to_string())?;
    if entries.is_empty() {
        *entries = load_history_from_disk(&app);
    }
    let entry = entries
        .iter()
        .find(|entry| entry.id == id)
        .cloned()
        .ok_or_else(|| "Screenshot was not found in local history.".to_string())?;
    drop(entries);

    let path = entry.edited_path.as_ref().unwrap_or(&entry.original_path);
    let image = image::open(existing_path_from_user_input(path)?)
        .map_err(|error| error.to_string())?
        .to_rgba8();
    copy_image_to_clipboard(image.width(), image.height(), image.into_raw())
}

#[tauri::command]
fn path_exists(path: String) -> bool {
    path_from_user_input(&path)
        .map(|path| path.is_file())
        .unwrap_or(false)
}

#[tauri::command]
fn window_target_at_cursor(frozen_state: State<'_, FrozenCaptureState>) -> Option<WindowTarget> {
    if let Ok(guard) = frozen_state.0.lock() {
        if let Some(frozen) = guard.as_ref() {
            let (x, y) = cursor_position_native()?;
            return window_target_at_point_from_snapshot(&frozen.windows, x, y);
        }
    }
    window_target_at_cursor_native()
}

#[tauri::command]
fn get_frozen_capture_frame(
    state: State<'_, FrozenCaptureState>,
    session_id: Option<String>,
) -> Option<String> {
    let guard = state.0.lock().ok()?;
    let frozen = guard.as_ref()?;
    if let Some(requested_id) = session_id.as_deref() {
        if frozen.session_id != requested_id {
            return None;
        }
    }
    Some(frozen.preview_data_url.clone())
}

#[tauri::command]
fn read_shot_data_url(path: String) -> Result<String, String> {
    let path = existing_path_from_user_input(&path)?;
    let metadata = fs::metadata(&path).map_err(|error| error.to_string())?;
    if metadata.len() > 32 * 1024 * 1024 {
        return Err("Shot file is too large to preview in the editor.".to_string());
    }
    let bytes = fs::read(&path).map_err(|error| error.to_string())?;
    Ok(format!("data:image/png;base64,{}", base64_encode(&bytes)))
}

#[tauri::command]
fn remove_local_data(app: AppHandle, store: State<'_, ShotStore>) -> Result<(), String> {
    hide_overlay(app.clone());
    hide_capture_overlay(app.clone());

    {
        let mut entries = store
            .entries
            .lock()
            .map_err(|_| "Shot history state is unavailable.".to_string())?;
        clear_history_entries(&mut entries);
    }

    remove_file_if_exists(&history_path(&app)?)?;
    remove_dir_if_exists(&shots_dir(&app)?)?;
    remove_file_if_exists(&app_data_root(&app)?.join("settings.json"))?;
    Ok(())
}

#[tauri::command]
fn validate_save_folder(app: AppHandle, save_folder: String) -> Result<String, String> {
    if save_folder.trim().is_empty() {
        let path = resolve_storage_folder(&app, None)?;
        if !path_is_inside(&path, &app_data_root(&app)?) {
            return Err("Default save folder must stay inside AtrisShot app data.".to_string());
        }
        return Ok(String::new());
    }
    Ok(display_path(&resolve_storage_folder(
        &app,
        Some(&save_folder),
    )?))
}

#[tauri::command]
fn open_storage_folder(app: AppHandle, save_folder: String) -> Result<(), String> {
    let path = resolve_storage_folder(&app, Some(&save_folder))?;
    open_folder(&path)
}

fn register_capture_shortcut(app: &AppHandle, shortcut: &str) -> Result<Shortcut, String> {
    let parsed: Shortcut = shortcut
        .parse()
        .map_err(|error| format!("Invalid shortcut: {error}"))?;
    app.global_shortcut()
        .on_shortcut(parsed, |app, _shortcut, event| {
            if event.state() == ShortcutState::Pressed {
                show_capture_overlay(app.clone());
            }
        })
        .map_err(|error| format!("Shortcut is unavailable: {error}"))?;
    Ok(parsed)
}

fn register_overlay_shortcut(app: &AppHandle, shortcut: &str) -> Result<Shortcut, String> {
    let parsed: Shortcut = shortcut
        .parse()
        .map_err(|error| format!("Invalid shortcut: {error}"))?;
    app.global_shortcut()
        .on_shortcut(parsed, |app, _shortcut, event| {
            if event.state() == ShortcutState::Pressed {
                toggle_overlay(app.clone(), None, None);
            }
        })
        .map_err(|error| format!("Shortcut is unavailable: {error}"))?;
    Ok(parsed)
}

fn shortcuts_conflict(left: &str, right: &str) -> bool {
    match (left.parse::<Shortcut>(), right.parse::<Shortcut>()) {
        (Ok(left), Ok(right)) => left.id() == right.id(),
        _ => left.trim().eq_ignore_ascii_case(right.trim()),
    }
}

fn active_shortcut(slot: &Mutex<Option<Shortcut>>) -> Option<Shortcut> {
    slot.lock().ok().and_then(|value| *value)
}

fn set_active_shortcut(slot: &Mutex<Option<Shortcut>>, value: Option<Shortcut>) {
    if let Ok(mut active) = slot.lock() {
        *active = value;
    }
}

fn shortcut_is_distinct(candidate: &str, active: Option<Shortcut>) -> bool {
    candidate
        .parse::<Shortcut>()
        .map(|parsed| active.map_or(true, |current| parsed.id() != current.id()))
        .unwrap_or(false)
}

#[tauri::command]
fn save_shortcut(
    app: AppHandle,
    state: State<'_, RegisteredShortcuts>,
    shortcut: String,
    previous_shortcut: Option<String>,
) -> Result<String, String> {
    let _ = previous_shortcut;
    let parsed: Shortcut = shortcut
        .parse()
        .map_err(|error| format!("Invalid shortcut: {error}"))?;
    let current = active_shortcut(&state.capture);
    let overlay_shortcut = settings_path(&app)
        .ok()
        .and_then(|path| overlay_shortcut_from_settings_file(&path))
        .unwrap_or_else(|| DEFAULT_OVERLAY_SHORTCUT.to_string());
    let overlay_active = active_shortcut(&state.overlay);
    if shortcuts_conflict(&shortcut, &overlay_shortcut)
        || overlay_active.is_some_and(|active| parsed.id() == active.id())
    {
        return Err("Capture and overlay shortcuts must be different.".to_string());
    }
    if current.is_some_and(|active| active.id() == parsed.id()) {
        return Ok(shortcut);
    }

    let registered = register_capture_shortcut(&app, &shortcut)?;
    if let Some(previous) = current {
        if let Err(error) = app.global_shortcut().unregister(previous) {
            let _ = app.global_shortcut().unregister(registered);
            return Err(format!("Previous shortcut could not be replaced: {error}"));
        }
    }

    set_active_shortcut(&state.capture, Some(registered));
    Ok(shortcut)
}

#[tauri::command]
fn save_overlay_shortcut(
    app: AppHandle,
    state: State<'_, RegisteredShortcuts>,
    shortcut: String,
    previous_shortcut: Option<String>,
) -> Result<String, String> {
    let _ = previous_shortcut;
    let parsed: Shortcut = shortcut
        .parse()
        .map_err(|error| format!("Invalid shortcut: {error}"))?;
    let current = active_shortcut(&state.overlay);
    let capture_shortcut = settings_path(&app)
        .ok()
        .and_then(|path| shortcut_from_settings_file(&path))
        .unwrap_or_else(|| DEFAULT_SHORTCUT.to_string());
    let capture_active = active_shortcut(&state.capture);
    if shortcuts_conflict(&shortcut, &capture_shortcut)
        || capture_active.is_some_and(|active| parsed.id() == active.id())
    {
        return Err("Capture and overlay shortcuts must be different.".to_string());
    }
    if current.is_some_and(|active| active.id() == parsed.id()) {
        return Ok(shortcut);
    }

    let registered = register_overlay_shortcut(&app, &shortcut)?;
    if let Some(previous) = current {
        if let Err(error) = app.global_shortcut().unregister(previous) {
            let _ = app.global_shortcut().unregister(registered);
            return Err(format!("Previous shortcut could not be replaced: {error}"));
        }
    }

    set_active_shortcut(&state.overlay, Some(registered));
    Ok(shortcut)
}

#[allow(dead_code)]
fn overlay_position(
    corner: &str,
    monitor_position: &PhysicalPosition<i32>,
    monitor_size: &PhysicalSize<u32>,
    window_size: &PhysicalSize<u32>,
) -> PhysicalPosition<i32> {
    let margin = 24;
    let bottom_margin = 72;
    let right = monitor_position.x
        + monitor_size
            .width
            .saturating_sub(window_size.width + margin as u32) as i32;
    let left = monitor_position.x + margin;
    let top = monitor_position.y + margin;
    let bottom = monitor_position.y
        + monitor_size
            .height
            .saturating_sub(window_size.height + bottom_margin as u32) as i32;
    match corner {
        "bottom-right" => PhysicalPosition {
            x: right,
            y: bottom,
        },
        "top-left" => PhysicalPosition { x: left, y: top },
        "top-right" => PhysicalPosition { x: right, y: top },
        _ => PhysicalPosition { x: left, y: bottom },
    }
}

fn overlay_target_size(width: f64, height: f64, scale_factor: f64) -> PhysicalSize<u32> {
    let scale_factor = scale_factor.max(0.1);
    PhysicalSize {
        width: (width * scale_factor).round().max(1.0) as u32,
        height: (height * scale_factor).round().max(1.0) as u32,
    }
}

const OVERLAY_CARD_WIDTH: f64 = 250.0;
const OVERLAY_CARD_HEIGHT: u32 = 175;
const OVERLAY_CONTENT_PADDING: u32 = 24;
const OVERLAY_CARD_GAP: u32 = 12;
const OVERLAY_WINDOW_WIDTH: f64 = OVERLAY_CARD_WIDTH + OVERLAY_CONTENT_PADDING as f64;

fn overlay_expanded_height(item_count: u32, max_height: u32) -> u32 {
    let item_count = item_count.max(1);
    let desired_height = OVERLAY_CONTENT_PADDING
        + (item_count * OVERLAY_CARD_HEIGHT)
        + (item_count.saturating_sub(1) * OVERLAY_CARD_GAP);
    desired_height.min(max_height)
}

fn overlay_visible_capacity(max_height: u32) -> u32 {
    ((max_height.saturating_sub(OVERLAY_CONTENT_PADDING) + OVERLAY_CARD_GAP)
        / (OVERLAY_CARD_HEIGHT + OVERLAY_CARD_GAP))
        .max(1)
}

fn overlay_position_in_work_area(
    corner: &str,
    work_area_position: &PhysicalPosition<i32>,
    work_area_size: &PhysicalSize<u32>,
    window_size: &PhysicalSize<u32>,
    scale_factor: f64,
) -> PhysicalPosition<i32> {
    let scale = scale_factor.max(0.1);
    let v_margin = (12.0 * scale).round() as i32;
    let left = work_area_position.x;
    let right =
        work_area_position.x + work_area_size.width.saturating_sub(window_size.width) as i32;
    let top = work_area_position.y + v_margin;
    let bottom = work_area_position.y
        + work_area_size
            .height
            .saturating_sub(window_size.height.saturating_add(v_margin as u32)) as i32;
    match corner {
        "bottom-right" => PhysicalPosition {
            x: right,
            y: bottom,
        },
        "top-left" => PhysicalPosition { x: left, y: top },
        "top-right" => PhysicalPosition { x: right, y: top },
        _ => PhysicalPosition { x: left, y: bottom },
    }
}

fn cursor_in_overlay_edge_zone(
    cursor: (i32, i32),
    corner: &str,
    work_area_position: &PhysicalPosition<i32>,
    work_area_size: &PhysicalSize<u32>,
    scale_factor: f64,
) -> bool {
    let edge_px = (6.0 * scale_factor.max(0.1)).round().max(4.0) as i32;
    let wa_top = work_area_position.y;
    let wa_bottom = work_area_position
        .y
        .saturating_add(work_area_size.height as i32);
    if cursor.1 < wa_top || cursor.1 >= wa_bottom {
        return false;
    }
    let wa_left = work_area_position.x;
    let wa_right = work_area_position
        .x
        .saturating_add(work_area_size.width as i32);
    if corner.ends_with("right") {
        let trigger_left = wa_right.saturating_sub(edge_px);
        cursor.0 >= trigger_left && cursor.0 < wa_right
    } else {
        cursor.0 >= wa_left && cursor.0 < wa_left.saturating_add(edge_px)
    }
}

fn cursor_in_expanded_overlay_zone(
    cursor: (i32, i32),
    pos: &PhysicalPosition<i32>,
    size: &PhysicalSize<u32>,
    pad_px: i32,
) -> bool {
    let left = pos.x.saturating_sub(pad_px);
    let top = pos.y.saturating_sub(pad_px);
    let right = pos
        .x
        .saturating_add(size.width as i32)
        .saturating_add(pad_px);
    let bottom = pos
        .y
        .saturating_add(size.height as i32)
        .saturating_add(pad_px);
    cursor.0 >= left && cursor.0 < right && cursor.1 >= top && cursor.1 < bottom
}

fn spawn_overlay_edge_watcher(app: AppHandle) {
    thread::spawn(move || {
        let mut edge_dwell_ticks: u8 = 0;
        loop {
            let Some(watcher) = app.try_state::<OverlayEdgeWatcher>() else {
                thread::sleep(Duration::from_millis(250));
                continue;
            };

            let snapshot = {
                let Ok(mut guard) = watcher.state.lock() else {
                    thread::sleep(Duration::from_millis(100));
                    continue;
                };
                while matches!(guard.mode, OverlayWatchMode::Disarmed) {
                    edge_dwell_ticks = 0;
                    guard = match watcher.wake.wait(guard) {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                }
                guard.mode.clone()
            };

            match snapshot {
                OverlayWatchMode::Disarmed => {
                    edge_dwell_ticks = 0;
                }
                OverlayWatchMode::ArmedEdge {
                    corner,
                    display_id,
                    cooldown_until,
                } => {
                    thread::sleep(Duration::from_millis(40));
                    if Instant::now() < cooldown_until || is_any_mouse_button_down_native() {
                        edge_dwell_ticks = 0;
                        continue;
                    }
                    let capture_visible = app
                        .get_webview_window("capture")
                        .and_then(|w| w.is_visible().ok())
                        .unwrap_or(false);
                    if capture_visible {
                        edge_dwell_ticks = 0;
                        continue;
                    }
                    let Some(cursor) = cursor_position_for_app(&app) else {
                        edge_dwell_ticks = 0;
                        continue;
                    };
                    let Some((monitor, _)) = resolve_overlay_monitor(&app, Some(&display_id))
                    else {
                        edge_dwell_ticks = 0;
                        continue;
                    };
                    let wa = monitor.work_area();
                    let in_edge = cursor_in_overlay_edge_zone(
                        cursor,
                        &corner,
                        &wa.position,
                        &wa.size,
                        monitor.scale_factor(),
                    );
                    if in_edge {
                        edge_dwell_ticks = edge_dwell_ticks.saturating_add(1);
                        if edge_dwell_ticks >= 2 {
                            edge_dwell_ticks = 0;
                            let should_emit = watcher
                                .state
                                .lock()
                                .ok()
                                .map(|mut guard| {
                                    if matches!(guard.mode, OverlayWatchMode::ArmedEdge { .. })
                                        && guard.active_item_count > 0
                                    {
                                        guard.mode = OverlayWatchMode::Disarmed;
                                        guard.last_edge_reveal = Some(Instant::now());
                                        true
                                    } else {
                                        false
                                    }
                                })
                                .unwrap_or(false);
                            if should_emit {
                                let _ = app.emit("result-overlay-edge-reveal", ());
                            }
                        }
                    } else {
                        edge_dwell_ticks = 0;
                    }
                }
                OverlayWatchMode::WatchExpanded {
                    pos,
                    size,
                    scale,
                    opened_by_edge,
                    entered_once,
                    grace_until,
                    outside_since,
                } => {
                    edge_dwell_ticks = 0;
                    thread::sleep(Duration::from_millis(50));
                    let overlay_visible = app
                        .get_webview_window("overlay")
                        .and_then(|w| w.is_visible().ok())
                        .unwrap_or(false);
                    if !overlay_visible {
                        continue;
                    }
                    if is_any_mouse_button_down_native() {
                        if let Ok(mut guard) = watcher.state.lock() {
                            if let OverlayWatchMode::WatchExpanded {
                                outside_since: ref mut slot,
                                ..
                            } = guard.mode
                            {
                                *slot = None;
                            }
                        }
                        continue;
                    }
                    let Some(cursor) = cursor_position_for_app(&app) else {
                        continue;
                    };
                    let pad_px = (16.0 * scale.max(0.1)).round() as i32;
                    let inside = cursor_in_expanded_overlay_zone(cursor, &pos, &size, pad_px);
                    let mut should_emit_leave = false;
                    if let Ok(mut guard) = watcher.state.lock() {
                        if let OverlayWatchMode::WatchExpanded {
                            entered_once: ref mut entered,
                            outside_since: ref mut outside,
                            ..
                        } = guard.mode
                        {
                            if inside {
                                *entered = true;
                                *outside = None;
                            } else if *entered
                                || entered_once
                                || (opened_by_edge && Instant::now() >= grace_until)
                            {
                                let started =
                                    outside.or(outside_since).unwrap_or_else(Instant::now);
                                *outside = Some(started);
                                if started.elapsed() >= Duration::from_millis(450) {
                                    guard.mode = OverlayWatchMode::Disarmed;
                                    should_emit_leave = true;
                                }
                            }
                        }
                    }
                    if should_emit_leave {
                        let _ = app.emit("result-overlay-pointer-left", ());
                    }
                }
            }
        }
    });
}

fn resolve_overlay_monitor(
    app: &AppHandle,
    requested_display_id: Option<&str>,
) -> Option<(tauri::Monitor, String)> {
    let effective_id = requested_display_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            settings_path(app)
                .ok()
                .map(|path| overlay_display_id_from_settings_file(&path))
                .unwrap_or_else(|| "primary".to_string())
        });

    if effective_id != "primary" {
        if let (Ok(display_list), Ok(monitors)) = (displays(), app.available_monitors()) {
            if let Some(target_display) = display_list.iter().find(|d| d.id == effective_id) {
                if let Some(matched) = monitors.iter().find(|m| {
                    let pos = m.position();
                    let size = m.size();
                    pos.x == target_display.x
                        && pos.y == target_display.y
                        && size.width == target_display.width
                        && size.height == target_display.height
                }) {
                    return Some((matched.clone(), effective_id));
                }
                let center_x = target_display.x + target_display.width as i32 / 2;
                let center_y = target_display.y + target_display.height as i32 / 2;
                if let Some(matched) = monitors.into_iter().find(|m| {
                    let pos = m.position();
                    let size = m.size();
                    center_x >= pos.x
                        && center_x < pos.x + size.width as i32
                        && center_y >= pos.y
                        && center_y < pos.y + size.height as i32
                }) {
                    return Some((matched, effective_id));
                }
            }
        }
    }

    let primary = app.primary_monitor().ok().flatten().or_else(|| {
        app.available_monitors()
            .ok()
            .and_then(|mut list| list.drain(..).next())
    })?;
    Some((primary, "primary".to_string()))
}

fn overlay_max_height_for_monitor(monitor: Option<&tauri::Monitor>) -> u32 {
    if let Some(monitor) = monitor {
        let scale = monitor.scale_factor().max(0.1);
        let logical_h = (monitor.work_area().size.height as f64 / scale).round() as u32;
        logical_h.saturating_sub(48).max(180)
    } else {
        720
    }
}

fn apply_overlay_window_geometry(
    window: &tauri::WebviewWindow,
    pos: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    show_window: bool,
) {
    set_window_capture_exclusion(window, false);
    if show_window {
        let webview: &tauri::Webview = window.as_ref();
        let _ = webview.show();
    }
    #[cfg(target_os = "windows")]
    if let Ok(hwnd) = window.hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_SHOWWINDOW,
        };
        let flags = if show_window {
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED
        } else {
            SWP_NOACTIVATE | SWP_FRAMECHANGED
        };
        unsafe {
            let _ = SetWindowPos(
                hwnd.0 as _,
                HWND_TOPMOST,
                pos.x,
                pos.y,
                size.width as i32,
                size.height as i32,
                flags,
            );
            let _ = SetWindowPos(
                hwnd.0 as _,
                HWND_TOPMOST,
                pos.x,
                pos.y,
                size.width as i32,
                size.height as i32,
                flags,
            );
        }
        return;
    }
    let _ = window.set_position(Position::Physical(pos));
    let _ = window.set_size(Size::Physical(size));
    let _ = window.set_always_on_top(true);
    if show_window {
        let _ = window.show();
    }
}

fn resolve_overlay_corner(app: &AppHandle, requested_corner: Option<&str>) -> String {
    requested_corner
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            settings_path(app)
                .ok()
                .map(|path| overlay_corner_from_settings_file(&path))
                .unwrap_or_else(|| "bottom-left".to_string())
        })
}

#[tauri::command]
fn get_overlay_metrics(
    app: AppHandle,
    overlay_display_id: Option<String>,
) -> OverlayPresentationResult {
    let resolved = resolve_overlay_monitor(&app, overlay_display_id.as_deref());
    let (monitor_ref, display_id) = match resolved.as_ref() {
        Some((monitor, id)) => (Some(monitor), id.clone()),
        None => (None, "primary".to_string()),
    };
    let max_height = overlay_max_height_for_monitor(monitor_ref);
    let visible_capacity = overlay_visible_capacity(max_height);
    OverlayPresentationResult {
        visible_capacity,
        max_height,
        display_id,
    }
}

#[tauri::command]
fn set_overlay_presentation(
    app: AppHandle,
    item_count: u32,
    state: String,
    overlay_corner: Option<String>,
    overlay_display_id: Option<String>,
) -> OverlayPresentationResult {
    let resolved = resolve_overlay_monitor(&app, overlay_display_id.as_deref());
    let (monitor_ref, display_id) = match resolved.as_ref() {
        Some((monitor, id)) => (Some(monitor), id.clone()),
        None => (None, "primary".to_string()),
    };
    let max_height = overlay_max_height_for_monitor(monitor_ref);
    let visible_capacity = overlay_visible_capacity(max_height);
    let result = OverlayPresentationResult {
        visible_capacity,
        max_height,
        display_id: display_id.clone(),
    };

    let Some(window) = app.get_webview_window("overlay") else {
        return result;
    };
    if state == "hidden" || item_count == 0 {
        hide_overlay_window(&window);
        if let Some(watcher) = app.try_state::<OverlayEdgeWatcher>() {
            watcher.set_disarmed(0);
        }
        return result;
    }

    let corner = resolve_overlay_corner(&app, overlay_corner.as_deref());
    if state == "collapsed" {
        hide_overlay_window(&window);
        let visibility_mode = settings_path(&app)
            .ok()
            .map(|path| overlay_visibility_mode_from_settings_file(&path))
            .unwrap_or_else(|| "edge-auto-hide".to_string());
        if let Some(watcher) = app.try_state::<OverlayEdgeWatcher>() {
            if visibility_mode == "edge-auto-hide" {
                watcher.arm_edge(item_count, corner, display_id);
            } else {
                watcher.set_disarmed(item_count);
            }
        }
        return result;
    }

    let effective_count = item_count.clamp(1, visible_capacity);
    let width = OVERLAY_WINDOW_WIDTH;
    let height = f64::from(overlay_expanded_height(effective_count, max_height));
    let scale_factor = monitor_ref
        .map(|monitor| monitor.scale_factor())
        .unwrap_or_else(|| window.scale_factor().unwrap_or(1.0));
    let target_size = overlay_target_size(width, height, scale_factor);

    let visibility_mode = settings_path(&app)
        .ok()
        .map(|path| overlay_visibility_mode_from_settings_file(&path))
        .unwrap_or_else(|| "edge-auto-hide".to_string());
    let edge_auto_hide_enabled = visibility_mode == "edge-auto-hide";

    if let Some(monitor) = monitor_ref {
        let work_area = monitor.work_area();
        let position = overlay_position_in_work_area(
            &corner,
            &work_area.position,
            &work_area.size,
            &target_size,
            scale_factor,
        );
        apply_overlay_window_geometry(&window, position, target_size, true);
        if let Some(watcher) = app.try_state::<OverlayEdgeWatcher>() {
            watcher.watch_expanded(
                item_count,
                position,
                target_size,
                scale_factor,
                edge_auto_hide_enabled,
            );
        }
    } else {
        let webview: &tauri::Webview = window.as_ref();
        let _ = webview.show();
        let _ = window.set_size(Size::Logical(LogicalSize::new(width, height)));
        let _ = window.set_always_on_top(true);
        let _ = window.show();
        if let Some(watcher) = app.try_state::<OverlayEdgeWatcher>() {
            watcher.set_disarmed(item_count);
        }
    }
    result
}

#[tauri::command]
fn set_overlay_stack_size(
    app: AppHandle,
    item_count: u32,
    overlay_corner: Option<String>,
    overlay_display_id: Option<String>,
) -> OverlayPresentationResult {
    set_overlay_presentation(
        app,
        item_count,
        "expanded".to_string(),
        overlay_corner,
        overlay_display_id,
    )
}

#[tauri::command]
fn reposition_overlay(
    app: AppHandle,
    overlay_corner: Option<String>,
    overlay_display_id: Option<String>,
) -> OverlayPresentationResult {
    let resolved = resolve_overlay_monitor(&app, overlay_display_id.as_deref());
    let (monitor_ref, display_id) = match resolved.as_ref() {
        Some((monitor, id)) => (Some(monitor), id.clone()),
        None => (None, "primary".to_string()),
    };
    let max_height = overlay_max_height_for_monitor(monitor_ref);
    let visible_capacity = overlay_visible_capacity(max_height);
    let result = OverlayPresentationResult {
        visible_capacity,
        max_height,
        display_id: display_id.clone(),
    };

    let corner = resolve_overlay_corner(&app, overlay_corner.as_deref());

    if let Some(window) = app.get_webview_window("overlay") {
        let is_visible = window.is_visible().unwrap_or(false);
        if is_visible {
            let scale_factor = monitor_ref
                .map(|monitor| monitor.scale_factor())
                .unwrap_or_else(|| window.scale_factor().unwrap_or(1.0));
            let active_count = app
                .try_state::<OverlayEdgeWatcher>()
                .and_then(|w| w.state.lock().ok().map(|g| g.active_item_count))
                .filter(|count| *count > 0)
                .or_else(|| {
                    app.try_state::<ShotStore>()
                        .map(|store| overlay_stack_count_from_store(&store))
                })
                .unwrap_or(1);
            let count = active_count.clamp(1, visible_capacity);
            let target_height = f64::from(overlay_expanded_height(count, max_height));
            let size = overlay_target_size(OVERLAY_WINDOW_WIDTH, target_height, scale_factor);

            if let Some(monitor) = monitor_ref {
                let work_area = monitor.work_area();
                let pos = overlay_position_in_work_area(
                    &corner,
                    &work_area.position,
                    &work_area.size,
                    &size,
                    scale_factor,
                );
                apply_overlay_window_geometry(&window, pos, size, true);
                let edge_auto_hide_enabled = settings_path(&app)
                    .ok()
                    .map(|path| {
                        overlay_visibility_mode_from_settings_file(&path) == "edge-auto-hide"
                    })
                    .unwrap_or(true);
                if let Some(watcher) = app.try_state::<OverlayEdgeWatcher>() {
                    watcher.watch_expanded(
                        active_count,
                        pos,
                        size,
                        scale_factor,
                        edge_auto_hide_enabled,
                    );
                }
            }
        } else if let Some(watcher) = app.try_state::<OverlayEdgeWatcher>() {
            watcher.update_armed_target(corner, display_id);
        }
    }

    let _ = app.emit("overlay-metrics-changed", &result);
    result
}

#[tauri::command]
fn show_overlay(
    app: AppHandle,
    overlay_corner: Option<String>,
    overlay_display_id: Option<String>,
) {
    let _ = overlay_corner;
    let resolved = resolve_overlay_monitor(&app, overlay_display_id.as_deref());
    let (monitor_ref, display_id) = match resolved.as_ref() {
        Some((monitor, id)) => (Some(monitor), id.clone()),
        None => (None, "primary".to_string()),
    };
    let max_height = overlay_max_height_for_monitor(monitor_ref);
    let visible_capacity = overlay_visible_capacity(max_height);
    let metrics = OverlayPresentationResult {
        visible_capacity,
        max_height,
        display_id,
    };
    if let Some(watcher) = app.try_state::<OverlayEdgeWatcher>() {
        watcher.clear_edge_reveal_marker();
    }
    let _ = app.emit("overlay-metrics-changed", &metrics);
    let _ = app.emit("result-overlay-opened", ());
}

#[tauri::command]
fn hide_overlay(app: AppHandle) {
    if let Some(window) = app.get_webview_window("overlay") {
        hide_overlay_window(&window);
    }
    if let Some(watcher) = app.try_state::<OverlayEdgeWatcher>() {
        watcher.set_disarmed(0);
    }
}

#[tauri::command]
fn toggle_overlay(
    app: AppHandle,
    overlay_corner: Option<String>,
    overlay_display_id: Option<String>,
) {
    let _ = (overlay_corner, overlay_display_id);
    if let Some(watcher) = app.try_state::<OverlayEdgeWatcher>() {
        watcher.clear_edge_reveal_marker();
    }
    let _ = app.emit("result-overlay-toggle-requested", ());
}

fn restore_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        ensure_window_on_screen(&window);
        let _ = window.set_focus();
    }
}

fn report_capture_unavailable(app: &AppHandle, code: &str) {
    restore_internal_windows_after_capture(app);
    restore_main_window(app);
    let _ = app.emit(
        "capture-unavailable",
        CaptureUnavailable {
            code: code.to_string(),
        },
    );
}

fn try_show_capture_overlay(app: &AppHandle, apply_delay: bool) -> Result<(), String> {
    let saved_settings = settings_path(app).ok();
    let freeze_enabled = saved_settings
        .as_deref()
        .map(freeze_screen_from_settings_file)
        .unwrap_or(true);
    let delay_ms = if apply_delay {
        saved_settings
            .as_deref()
            .map(capture_delay_ms_from_settings_file)
            .unwrap_or(0)
    } else {
        0
    };
    if delay_ms > 0 {
        thread::sleep(Duration::from_millis(delay_ms));
    }

    let display_list = displays()?;
    let (x, y, width, height) = virtual_display_bounds(&display_list)
        .ok_or_else(|| "No capturable display is available.".to_string())?;
    let window = app
        .get_webview_window("capture")
        .ok_or_else(|| "Capture overlay window is unavailable.".to_string())?;

    let _hidden_count = hide_internal_windows_for_capture(app);

    let session_id = if freeze_enabled {
        let windows = snapshot_visible_windows_native();
        let frozen_image = match capture_virtual_bounds_image(x, y, width, height) {
            Ok(img) => img,
            Err(error) => {
                restore_internal_windows_after_capture(app);
                return Err(error);
            }
        };
        let preview_data_url = match encode_frozen_preview_data_url(&frozen_image) {
            Ok(url) => url,
            Err(error) => {
                restore_internal_windows_after_capture(app);
                return Err(error);
            }
        };
        let id = now_id();
        let bounds = VirtualDisplayBounds {
            x,
            y,
            width,
            height,
        };
        if let Some(state) = app.try_state::<FrozenCaptureState>() {
            if let Ok(mut guard) = state.0.lock() {
                *guard = Some(FrozenCaptureSession {
                    session_id: id.clone(),
                    image: frozen_image,
                    bounds,
                    windows,
                    preview_data_url,
                });
            }
        }
        Some(id)
    } else {
        if let Some(state) = app.try_state::<FrozenCaptureState>() {
            if let Ok(mut guard) = state.0.lock() {
                *guard = None;
            }
        }
        None
    };

    set_window_capture_exclusion(&window, false);

    let _ = window.set_position(Position::Physical(PhysicalPosition { x, y }));
    let _ = window.set_size(Size::Physical(PhysicalSize { width, height }));
    let _ = window.set_always_on_top(true);

    if let Err(error) = window.show() {
        clear_frozen_capture_state(app);
        restore_internal_windows_after_capture(app);
        return Err(error.to_string());
    }

    #[cfg(target_os = "windows")]
    if let Ok(hwnd) = window.hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetForegroundWindow, SetWindowPos, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_SHOWWINDOW,
        };
        unsafe {
            let _ = SetWindowPos(
                hwnd.0 as _,
                HWND_TOPMOST,
                x,
                y,
                width as i32,
                height as i32,
                SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            );
            let _ = SetWindowPos(
                hwnd.0 as _,
                HWND_TOPMOST,
                x,
                y,
                width as i32,
                height as i32,
                SWP_SHOWWINDOW | SWP_FRAMECHANGED,
            );
            let _ = SetForegroundWindow(hwnd.0 as _);
        }
    }

    let _ = window.set_focus();
    let _ = app.emit(
        "capture-overlay-opened",
        CaptureOverlayOpenedPayload {
            displays: display_list,
            bounds: VirtualDisplayBounds {
                x,
                y,
                width,
                height,
            },
            frozen: freeze_enabled,
            session_id,
        },
    );
    Ok(())
}

fn clear_frozen_capture_state(app: &AppHandle) {
    if let Some(state) = app.try_state::<FrozenCaptureState>() {
        if let Ok(mut guard) = state.0.lock() {
            *guard = None;
        }
    }
}

fn launch_capture_overlay(app: AppHandle, delay_ms: u64, apply_delay: bool, hide_first: bool) {
    if CAPTURE_OVERLAY_OPENING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }

    if hide_first {
        hide_capture_overlay_window(&app);
    }

    if delay_ms > 0 {
        thread::spawn(move || {
            let _guard = CaptureOverlayOpeningGuard;
            if !apply_delay {
                thread::sleep(Duration::from_millis(delay_ms));
            }
            if let Err(error) = try_show_capture_overlay(&app, apply_delay) {
                let code = if error.contains("No capturable display") {
                    "no-display"
                } else {
                    "overlay-unavailable"
                };
                eprintln!("AtrisShot capture overlay could not be shown: {error}");
                report_capture_unavailable(&app, code);
            }
        });
    } else {
        let _guard = CaptureOverlayOpeningGuard;
        if let Err(error) = try_show_capture_overlay(&app, false) {
            let code = if error.contains("No capturable display") {
                "no-display"
            } else {
                "overlay-unavailable"
            };
            eprintln!("AtrisShot capture overlay could not be shown: {error}");
            report_capture_unavailable(&app, code);
        }
    }
}

#[tauri::command]
fn show_capture_overlay(app: AppHandle) {
    let delay_ms = settings_path(&app)
        .ok()
        .as_deref()
        .map(capture_delay_ms_from_settings_file)
        .unwrap_or(0);
    launch_capture_overlay(app, delay_ms, delay_ms > 0, false);
}

#[tauri::command]
fn refresh_capture_overlay(app: AppHandle) {
    let wait_ms = settings_path(&app)
        .ok()
        .as_deref()
        .map(capture_delay_ms_from_settings_file)
        .unwrap_or(0)
        .max(120);
    launch_capture_overlay(app, wait_ms, false, true);
}

#[tauri::command]
fn hide_capture_overlay(app: AppHandle) {
    hide_capture_overlay_window(&app);
    restore_internal_windows_after_capture(&app);
}

fn hide_capture_overlay_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("capture") {
        hide_window_native(&window);
    }
    clear_frozen_capture_state(app);
}

#[tauri::command]
fn open_main_window(app: AppHandle) {
    restore_main_window(&app);
}

fn ensure_window_on_screen(window: &tauri::WebviewWindow) {
    let Ok(position) = window.outer_position() else {
        return;
    };
    let Ok(size) = window.outer_size() else {
        return;
    };
    let Ok(display_list) = displays() else {
        return;
    };
    let right = position.x.saturating_add(size.width as i32);
    let bottom = position.y.saturating_add(size.height as i32);
    let intersects = display_list.iter().any(|display| {
        right > display.x
            && position.x < display.x.saturating_add(display.width as i32)
            && bottom > display.y
            && position.y < display.y.saturating_add(display.height as i32)
    });
    if intersects {
        return;
    }
    if let Some(display) = display_list
        .iter()
        .find(|display| display.primary)
        .or_else(|| display_list.first())
    {
        let x = display.x + (display.width.saturating_sub(size.width) / 2) as i32;
        let y = display.y + (display.height.saturating_sub(size.height) / 2) as i32;
        let _ = window.set_position(Position::Physical(PhysicalPosition { x, y }));
    }
}

fn center_window(window: &tauri::WebviewWindow, app: &AppHandle) {
    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else {
        return;
    };
    let Ok(size) = window.outer_size() else {
        return;
    };
    let monitor_position = monitor.position();
    let monitor_size = monitor.size();
    let x = monitor_position.x + ((monitor_size.width.saturating_sub(size.width)) / 2) as i32;
    let y = monitor_position.y + ((monitor_size.height.saturating_sub(size.height)) / 2) as i32;
    let _ = window.set_position(Position::Physical(PhysicalPosition { x, y }));
}

#[tauri::command]
fn open_editor_window(app: AppHandle, id: String, mode: Option<EditorMode>) {
    if let Some(window) = app.get_webview_window("editor") {
        set_window_capture_exclusion(&window, false);
        let webview: &tauri::Webview = window.as_ref();
        let _ = webview.show();
        center_window(&window, &app);
        let _ = window.show();
        center_window(&window, &app);
        let _ = window.set_focus();
        let _ = app.emit(
            "editor-shot-requested",
            EditorShotRequestedPayload {
                id,
                mode: mode.unwrap_or_default(),
            },
        );
    }
}

#[tauri::command]
fn hide_editor_window(app: AppHandle) {
    if let Some(window) = app.get_webview_window("editor") {
        let webview: &tauri::Webview = window.as_ref();
        let _ = webview.hide();
        let _ = window.hide();
    }
}

fn build_tray_menu(app: &AppHandle, locale: &str) -> tauri::Result<Menu<tauri::Wry>> {
    let turkish = locale == "tr";
    let open = MenuItem::with_id(
        app,
        "open",
        if turkish {
            "AtrisShot'u Aç"
        } else {
            "Open AtrisShot"
        },
        true,
        None::<&str>,
    )?;
    let capture = MenuItem::with_id(
        app,
        "capture",
        if turkish {
            "Ekran Görüntüsü Al"
        } else {
            "Capture Screenshot"
        },
        true,
        None::<&str>,
    )?;
    let overlay = MenuItem::with_id(
        app,
        "overlay",
        if turkish {
            "Sonucu Göster"
        } else {
            "Show Result Overlay"
        },
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(
        app,
        "quit",
        if turkish { "Çıkış" } else { "Exit" },
        true,
        None::<&str>,
    )?;
    Menu::with_items(app, &[&open, &capture, &overlay, &quit])
}

#[tauri::command]
fn set_tray_locale(app: AppHandle, locale: String) -> Result<(), String> {
    let menu = build_tray_menu(&app, &locale).map_err(|error| error.to_string())?;
    if let Some(tray) = app.tray_by_id("main-tray") {
        tray.set_menu(Some(menu))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn restart_application(app: AppHandle) {
    app.restart();
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            restore_main_window(app);
        }))
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_drag::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(ShotStore::default())
        .manage(FrozenCaptureState::default())
        .manage(OverlayEdgeWatcher::default())
        .manage(RegisteredShortcuts::default())
        .manage(auth::AccessGate::default())
        .setup(|app| {
            for label in ["editor", "overlay", "capture"] {
                if let Some(window) = app.get_webview_window(label) {
                    if label == "editor" || label == "overlay" {
                        hide_overlay_window(&window);
                    } else {
                        hide_window_native(&window);
                    }
                }
            }
            clear_capture_exclusion(app.handle());
            spawn_overlay_edge_watcher(app.handle().clone());
            if let (Some(window), Some(icon)) =
                (app.get_webview_window("main"), app.default_window_icon())
            {
                let _ = window.set_icon(icon.clone());
                ensure_window_on_screen(&window);
                let _ = window.set_focus();
            }
            let saved_settings_path = settings_path(app.handle()).ok();
            let startup_shortcut = saved_settings_path
                .as_deref()
                .and_then(shortcut_from_settings_file)
                .unwrap_or_else(|| DEFAULT_SHORTCUT.to_string());
            let capture_active = match register_capture_shortcut(app.handle(), &startup_shortcut) {
                Ok(active) => Some(active),
                Err(_) if startup_shortcut != DEFAULT_SHORTCUT => {
                    register_capture_shortcut(app.handle(), DEFAULT_SHORTCUT).ok()
                }
                Err(_) => None,
            };
            set_active_shortcut(&app.state::<RegisteredShortcuts>().capture, capture_active);

            let overlay_shortcut = saved_settings_path
                .as_deref()
                .and_then(overlay_shortcut_from_settings_file)
                .unwrap_or_else(|| DEFAULT_OVERLAY_SHORTCUT.to_string());
            let mut overlay_active = None;
            if shortcut_is_distinct(&overlay_shortcut, capture_active) {
                overlay_active = register_overlay_shortcut(app.handle(), &overlay_shortcut).ok();
            }
            if overlay_active.is_none()
                && overlay_shortcut != DEFAULT_OVERLAY_SHORTCUT
                && shortcut_is_distinct(DEFAULT_OVERLAY_SHORTCUT, capture_active)
            {
                overlay_active =
                    register_overlay_shortcut(app.handle(), DEFAULT_OVERLAY_SHORTCUT).ok();
            }
            set_active_shortcut(&app.state::<RegisteredShortcuts>().overlay, overlay_active);

            if let Some(icon) = app.default_window_icon() {
                let menu = build_tray_menu(app.handle(), "en")?;
                let tray = TrayIconBuilder::with_id("main-tray")
                    .menu(&menu)
                    .show_menu_on_left_click(false)
                    .on_menu_event(|app, event| match event.id().as_ref() {
                        "open" => {
                            restore_main_window(app);
                        }
                        "capture" => {
                            show_capture_overlay(app.clone());
                        }
                        "overlay" => toggle_overlay(app.clone(), None, None),
                        "quit" => app.exit(0),
                        _ => {}
                    })
                    .on_tray_icon_event(|tray, event| {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = event
                        {
                            restore_main_window(tray.app_handle());
                        }
                    })
                    .icon(icon.clone());
                if let Err(error) = tray.build(app) {
                    eprintln!("AtrisShot tray icon could not be created: {error}");
                }
            } else {
                eprintln!(
                    "AtrisShot tray icon skipped because the default window icon is unavailable."
                );
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            auth::authorize_product_access,
            auth::revoke_product_access,
            auth::store_session_token,
            auth::read_session_token,
            auth::delete_session_token,
            list_displays,
            list_shot_history,
            capture_shot,
            delete_shot,
            delete_shots,
            clear_shot_history,
            latest_shot,
            apply_annotations,
            reveal_shot,
            copy_shot_path,
            copy_shot_image,
            path_exists,
            window_target_at_cursor,
            read_shot_data_url,
            remove_local_data,
            validate_save_folder,
            open_storage_folder,
            save_shortcut,
            save_overlay_shortcut,
            show_overlay,
            set_overlay_stack_size,
            set_overlay_presentation,
            reposition_overlay,
            get_overlay_metrics,
            hide_overlay,
            toggle_overlay,
            show_capture_overlay,
            refresh_capture_overlay,
            get_frozen_capture_frame,
            hide_capture_overlay,
            open_main_window,
            open_editor_window,
            hide_editor_window,
            set_tray_locale,
            restart_application,
            prune_shot_history,
        ])
        .on_window_event(|window, event| {
            if matches!(window.label(), "main" | "editor") {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    if window.label() == "editor" {
                        hide_editor_window(window.app_handle().clone());
                    } else {
                        let _ = window.hide();
                    }
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("build AtrisShot")
        .run(|_app, _event| {});
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_paths_do_not_escape_root() {
        let root = Path::new("data");
        assert!(path_is_inside(Path::new("data/shots/shot.png"), root));
        assert!(!path_is_inside(Path::new("../shot.png"), root));
    }

    #[test]
    fn history_limit_is_clamped_to_supported_range() {
        assert_eq!(normalized_history_limit(None), 100);
        assert_eq!(normalized_history_limit(Some(1)), 10);
        assert_eq!(normalized_history_limit(Some(120)), 120);
        assert_eq!(normalized_history_limit(Some(900)), 900);
        assert_eq!(normalized_history_limit(Some(1500)), 1000);
    }

    #[test]
    fn virtual_display_bounds_include_negative_and_secondary_monitor_coordinates() {
        let displays = vec![
            DisplayInfo {
                id: "primary".to_string(),
                name: "Primary".to_string(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale_factor: 1.25,
                primary: true,
            },
            DisplayInfo {
                id: "left".to_string(),
                name: "Left".to_string(),
                x: -1280,
                y: 120,
                width: 1280,
                height: 1024,
                scale_factor: 1.0,
                primary: false,
            },
        ];
        assert_eq!(
            virtual_display_bounds(&displays),
            Some((-1280, 0, 3200, 1144))
        );
        assert_eq!(virtual_display_bounds(&[]), None);
    }

    #[test]
    fn shortcut_settings_json_reads_saved_shortcut() {
        let settings = r#"{
            "shotSettings": {
                "shortcut": "Ctrl+Alt+S",
                "overlayShortcut": "Ctrl+Shift+O",
                "clipboardMode": "image"
            }
        }"#;
        assert_eq!(
            shortcut_from_settings_json(settings),
            Some("Ctrl+Alt+S".to_string())
        );
        assert_eq!(
            overlay_shortcut_from_settings_json(settings),
            Some("Ctrl+Shift+O".to_string())
        );
        assert_eq!(
            shortcut_from_settings_json(r#"{"shotSettings":{"shortcut":"   "}}"#),
            None
        );
        assert_eq!(
            shortcut_from_settings_json(r#"{"other":{"shortcut":"Ctrl+Alt+S"}}"#),
            None
        );
    }

    #[test]
    fn shortcut_conflict_check_is_trimmed_and_case_insensitive() {
        assert!(shortcuts_conflict("Ctrl+Shift+O", " ctrl+shift+o "));
        assert!(!shortcuts_conflict("Ctrl+Shift+S", "Ctrl+Shift+O"));
    }

    #[test]
    fn shortcut_distinct_check_uses_registered_hotkey_id() {
        let active = "Ctrl+Shift+O"
            .parse::<Shortcut>()
            .expect("parse active shortcut");
        assert!(!shortcut_is_distinct("ctrl+shift+o", Some(active)));
        assert!(shortcut_is_distinct("Ctrl+Alt+O", Some(active)));
        assert!(shortcut_is_distinct("Ctrl+Alt+O", None));
    }

    #[test]
    fn arrowhead_stays_at_the_second_point() {
        let white = Rgba([255, 255, 255, 255]);
        let red = Rgba([239, 68, 68, 255]);
        let mut right = RgbaImage::from_pixel(100, 64, white);
        draw_arrow(
            &mut right,
            &AnnotationPoint { x: 10.0, y: 32.0 },
            &AnnotationPoint { x: 50.0, y: 32.0 },
            red,
            3,
        );
        let rightmost = right
            .enumerate_pixels()
            .filter(|(_, _, pixel)| **pixel != white)
            .map(|(x, _, _)| x)
            .max()
            .expect("right arrow pixels");
        assert!(
            rightmost <= 51,
            "arrowhead crossed the endpoint: {rightmost}"
        );

        let mut left = RgbaImage::from_pixel(100, 64, white);
        draw_arrow(
            &mut left,
            &AnnotationPoint { x: 50.0, y: 32.0 },
            &AnnotationPoint { x: 10.0, y: 32.0 },
            red,
            3,
        );
        let leftmost = left
            .enumerate_pixels()
            .filter(|(_, _, pixel)| **pixel != white)
            .map(|(x, _, _)| x)
            .min()
            .expect("left arrow pixels");
        assert!(leftmost >= 9, "arrowhead crossed the endpoint: {leftmost}");
    }

    #[test]
    fn annotation_text_preserves_case_and_unicode_glyphs() {
        let white = Rgba([255, 255, 255, 255]);
        let red = Rgba([239, 68, 68, 255]);
        let origin = AnnotationPoint { x: 4.0, y: 4.0 };
        let mut lower = RgbaImage::from_pixel(260, 80, white);
        let mut upper = RgbaImage::from_pixel(260, 80, white);
        let mut unicode = RgbaImage::from_pixel(260, 80, white);
        draw_text(&mut lower, &origin, 240.0, 64.0, "small", red, 24);
        draw_text(&mut upper, &origin, 240.0, 64.0, "SMALL", red, 24);
        draw_text(&mut unicode, &origin, 240.0, 64.0, "çŞğİöÜ", red, 24);
        assert_ne!(lower.as_raw(), upper.as_raw());
        assert!(unicode.pixels().any(|pixel| *pixel != white));
    }

    #[test]
    fn history_mutation_helpers_delete_and_clear_entries() {
        let mut entries = vec![
            sample_history_entry("one"),
            sample_history_entry("two"),
            sample_history_entry("three"),
        ];
        remove_history_entry(&mut entries, "one");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "two");
        let removed = remove_history_entries(&mut entries, &["two".to_string()]);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].id, "two");
        assert_eq!(entries[0].id, "three");
        clear_history_entries(&mut entries);
        assert!(entries.is_empty());
    }

    #[test]
    fn history_annotations_round_trip_and_legacy_entries_default_empty() {
        let mut entry = sample_history_entry("annotated");
        entry.annotations = vec![ShotAnnotation {
            id: "text-1".to_string(),
            tool: "text".to_string(),
            color: "#ffffff".to_string(),
            stroke_width: Some(1),
            blur_pixel_size: None,
            points: vec![AnnotationPoint { x: 10.0, y: 12.0 }],
            text: Some("Editable".to_string()),
            font_size: Some(24),
        }];

        let encoded = serde_json::to_value(&entry).expect("serialize annotated history");
        let decoded: ShotHistoryEntry =
            serde_json::from_value(encoded.clone()).expect("deserialize annotated history");
        assert_eq!(decoded.annotations[0].id, "text-1");
        assert_eq!(decoded.annotations[0].text.as_deref(), Some("Editable"));

        let mut legacy = encoded;
        legacy
            .as_object_mut()
            .expect("history object")
            .remove("annotations");
        legacy
            .as_object_mut()
            .expect("history object")
            .remove("editRevision");
        let legacy_entry: ShotHistoryEntry =
            serde_json::from_value(legacy).expect("deserialize legacy history");
        assert!(legacy_entry.annotations.is_empty());
        assert_eq!(legacy_entry.edit_revision, 0);
    }

    #[test]
    fn history_entry_file_cleanup_removes_original_edited_and_thumbnail() {
        let id = now_id();
        let root = std::env::temp_dir().join(format!("atrisshot-entry-cleanup-test-{id}"));
        fs::create_dir_all(&root).expect("create cleanup test dir");
        let original = root.join("original.png");
        let edited = root.join("edited.png");
        let thumbnail = root.join("thumb.png");
        fs::write(&original, b"original").expect("write original");
        fs::write(&edited, b"edited").expect("write edited");
        fs::write(&thumbnail, b"thumb").expect("write thumbnail");

        let mut entry = sample_history_entry("cleanup");
        entry.original_path = original.to_string_lossy().to_string();
        entry.edited_path = Some(edited.to_string_lossy().to_string());
        entry.thumbnail_path = Some(thumbnail.to_string_lossy().to_string());

        remove_history_entry_files_checked(&entry).expect("history files should be removed");

        assert!(!original.exists());
        assert!(!edited.exists());
        assert!(!thumbnail.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn prune_entries_removes_excess_files_including_preview() {
        let id = now_id();
        let root = std::env::temp_dir().join(format!("atrisshot-prune-test-{id}"));
        let preview_dir = root.join("_preview");
        fs::create_dir_all(&preview_dir).expect("create preview dir");

        let mut entries = Vec::new();
        for i in 0..5 {
            let orig = root.join(format!("atrisshot-item-{i}.png"));
            let thumb = preview_dir.join(format!("atrisshot-item-{i}-thumb-item-{i}.png"));
            fs::write(&orig, b"orig").expect("write orig");
            fs::write(&thumb, b"thumb").expect("write thumb");
            let mut e = sample_history_entry(&format!("item-{i}"));
            e.original_path = orig.to_string_lossy().to_string();
            e.thumbnail_path = Some(thumb.to_string_lossy().to_string());
            entries.push(e);
        }

        let pruned = prune_entries_to_limit(&mut entries, 3);
        assert_eq!(entries.len(), 3);
        assert_eq!(pruned.len(), 2);

        for i in 0..3 {
            assert!(root.join(format!("atrisshot-item-{i}.png")).exists());
            assert!(preview_dir
                .join(format!("atrisshot-item-{i}-thumb-item-{i}.png"))
                .exists());
        }
        for i in 3..5 {
            assert!(!root.join(format!("atrisshot-item-{i}.png")).exists());
            assert!(!preview_dir
                .join(format!("atrisshot-item-{i}-thumb-item-{i}.png"))
                .exists());
        }

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn existing_path_rejects_empty_or_missing_paths() {
        assert!(existing_path_from_user_input("").is_err());
        assert!(existing_path_from_user_input("definitely-missing-shot.png").is_err());
    }

    #[test]
    fn plain_path_accepts_missing_paths_for_copying() {
        assert!(path_from_user_input("").is_err());
        assert!(path_from_user_input("definitely-missing-shot.png").is_ok());
    }

    #[test]
    fn remove_helpers_ignore_missing_paths_and_remove_existing_items() {
        let id = now_id();
        let root = std::env::temp_dir().join(format!("atrisshot-remove-test-{id}"));
        let file = root.join("settings.json");
        let dir = root.join("shots");
        fs::create_dir_all(&dir).expect("create test dir");
        fs::write(&file, b"{}").expect("write test file");

        remove_file_if_exists(&file).expect("remove file");
        remove_dir_if_exists(&dir).expect("remove dir");
        remove_file_if_exists(&file).expect("ignore missing file");
        remove_dir_if_exists(&dir).expect("ignore missing dir");

        assert!(!file.exists());
        assert!(!dir.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn custom_save_folder_is_created_and_rejects_files() {
        let id = now_id();
        let root = std::env::temp_dir().join(format!("atrisshot-storage-test-{id}"));
        let target = root.join("shots");
        let resolved = validate_custom_save_folder(target.to_str().expect("target path"))
            .expect("create save folder");
        assert!(resolved.exists());
        assert!(resolved.is_dir());

        let file = root.join("not-a-folder.txt");
        fs::write(&file, b"not a folder").expect("write test file");
        assert!(validate_custom_save_folder(file.to_str().expect("file path")).is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn overlay_position_uses_selected_corner() {
        let monitor_position = PhysicalPosition { x: 100, y: 200 };
        let monitor_size = PhysicalSize {
            width: 1920,
            height: 1080,
        };
        let window_size = PhysicalSize {
            width: 320,
            height: 104,
        };
        assert_eq!(
            overlay_position(
                "bottom-left",
                &monitor_position,
                &monitor_size,
                &window_size
            ),
            PhysicalPosition { x: 124, y: 1104 }
        );
        assert_eq!(
            overlay_position(
                "bottom-right",
                &monitor_position,
                &monitor_size,
                &window_size
            ),
            PhysicalPosition { x: 1676, y: 1104 }
        );
        assert_eq!(
            overlay_position("top-right", &monitor_position, &monitor_size, &window_size),
            PhysicalPosition { x: 1676, y: 224 }
        );
    }

    #[test]
    fn overlay_target_size_scales_logical_dimensions() {
        assert_eq!(
            overlay_target_size(32.0, 64.0, 1.0),
            PhysicalSize {
                width: 32,
                height: 64,
            }
        );
        assert_eq!(
            overlay_target_size(32.0, 64.0, 1.25),
            PhysicalSize {
                width: 40,
                height: 80,
            }
        );
    }

    #[test]
    fn expanded_overlay_height_matches_card_stack_and_max_height() {
        assert_eq!(OVERLAY_CARD_WIDTH, 250.0);
        assert_eq!(overlay_expanded_height(0, 1_000), 199);
        assert_eq!(overlay_expanded_height(1, 1_000), 199);
        assert_eq!(overlay_expanded_height(2, 1_000), 386);
        assert_eq!(overlay_expanded_height(5, 1_000), 947);
        assert_eq!(overlay_expanded_height(6, 2_000), 1134);
        assert_eq!(overlay_expanded_height(5, 500), 500);
    }

    #[test]
    fn editor_event_payload_serializes_default_edit_mode() {
        let payload = EditorShotRequestedPayload {
            id: "shot-id".to_string(),
            mode: EditorMode::default(),
        };
        let encoded = serde_json::to_value(payload).expect("serialize editor event payload");
        assert_eq!(encoded["id"], "shot-id");
        assert_eq!(encoded["mode"], "edit");
    }

    #[test]
    fn shape_stroke_width_changes_rendered_pixels() {
        fn non_white_pixels(image: &RgbaImage) -> usize {
            image
                .pixels()
                .filter(|pixel| **pixel != Rgba([255, 255, 255, 255]))
                .count()
        }

        let start = AnnotationPoint { x: 8.0, y: 8.0 };
        let end = AnnotationPoint { x: 44.0, y: 34.0 };
        let color = Rgba([14, 165, 233, 245]);

        let mut thin_rect = RgbaImage::from_pixel(64, 48, Rgba([255, 255, 255, 255]));
        let mut thick_rect = thin_rect.clone();
        draw_rect(&mut thin_rect, &start, &end, color, 1);
        draw_rect(&mut thick_rect, &start, &end, color, 7);
        assert!(non_white_pixels(&thick_rect) > non_white_pixels(&thin_rect));

        let mut thin_ellipse = RgbaImage::from_pixel(64, 48, Rgba([255, 255, 255, 255]));
        let mut thick_ellipse = thin_ellipse.clone();
        draw_ellipse(&mut thin_ellipse, &start, &end, color, 1);
        draw_ellipse(&mut thick_ellipse, &start, &end, color, 7);
        assert!(non_white_pixels(&thick_ellipse) > non_white_pixels(&thin_ellipse));
    }

    #[test]
    fn blur_pixel_size_changes_rendered_pixels() {
        let mut small_pixel_size = RgbaImage::new(72, 48);
        for y in 0..small_pixel_size.height() {
            for x in 0..small_pixel_size.width() {
                small_pixel_size.put_pixel(
                    x,
                    y,
                    Rgba([
                        (x * 3).min(255) as u8,
                        (y * 5).min(255) as u8,
                        ((x + y) * 2).min(255) as u8,
                        255,
                    ]),
                );
            }
        }
        let mut large_pixel_size = small_pixel_size.clone();
        let start = AnnotationPoint { x: 0.0, y: 0.0 };
        let end = AnnotationPoint { x: 72.0, y: 48.0 };

        pixelate_region(&mut small_pixel_size, &start, &end, 4);
        pixelate_region(&mut large_pixel_size, &start, &end, 36);

        assert_ne!(small_pixel_size.as_raw(), large_pixel_size.as_raw());
    }

    #[test]
    fn render_annotations_writes_edited_png() {
        let id = now_id();
        let root = std::env::temp_dir().join(format!("atrisshot-render-test-{id}"));
        fs::create_dir_all(&root).expect("create test directory");
        let original = root.join("original.png");
        let edited = root.join("edited.png");
        let mut image = RgbaImage::new(80, 60);
        for pixel in image.pixels_mut() {
            *pixel = Rgba([255, 255, 255, 255]);
        }
        image.save(&original).expect("write original");
        let annotations = vec![
            ShotAnnotation {
                id: "rectangle".to_string(),
                tool: "rectangle".to_string(),
                color: "#0ea5e9".to_string(),
                stroke_width: Some(3),
                blur_pixel_size: None,
                points: vec![
                    AnnotationPoint { x: 8.0, y: 8.0 },
                    AnnotationPoint { x: 48.0, y: 34.0 },
                ],
                text: None,
                font_size: None,
            },
            ShotAnnotation {
                id: "ellipse".to_string(),
                tool: "ellipse".to_string(),
                color: "#22c55e".to_string(),
                stroke_width: Some(3),
                blur_pixel_size: None,
                points: vec![
                    AnnotationPoint { x: 54.0, y: 8.0 },
                    AnnotationPoint { x: 74.0, y: 32.0 },
                ],
                text: None,
                font_size: None,
            },
            ShotAnnotation {
                id: "line".to_string(),
                tool: "line".to_string(),
                color: "#f59e0b".to_string(),
                stroke_width: Some(3),
                blur_pixel_size: None,
                points: vec![
                    AnnotationPoint { x: 10.0, y: 52.0 },
                    AnnotationPoint { x: 70.0, y: 52.0 },
                ],
                text: None,
                font_size: None,
            },
            ShotAnnotation {
                id: "text".to_string(),
                tool: "text".to_string(),
                color: "#ef4444".to_string(),
                stroke_width: Some(1),
                blur_pixel_size: None,
                points: vec![AnnotationPoint { x: 12.0, y: 40.0 }],
                text: Some("OK".to_string()),
                font_size: Some(14),
            },
        ];
        render_annotations(&original, &edited, &annotations).expect("render annotations");
        assert!(edited.exists());
        assert!(fs::metadata(&edited).expect("edited metadata").len() > 0);
        let edited_image = image::open(&edited).expect("open edited image").to_rgba8();
        assert_ne!(*edited_image.get_pixel(74, 20), Rgba([255, 255, 255, 255]));
        assert_ne!(*edited_image.get_pixel(40, 52), Rgba([255, 255, 255, 255]));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn render_annotations_rebuilds_from_original_on_second_save() {
        let id = now_id();
        let root = std::env::temp_dir().join(format!("atrisshot-render-repeat-test-{id}"));
        fs::create_dir_all(&root).expect("create test directory");
        let original = root.join("original.png");
        let edited = root.join("edited.png");
        let image = RgbaImage::from_pixel(80, 60, Rgba([255, 255, 255, 255]));
        image.save(&original).expect("write original");
        let first = vec![ShotAnnotation {
            id: "first".to_string(),
            tool: "rectangle".to_string(),
            color: "#ef4444".to_string(),
            stroke_width: Some(3),
            blur_pixel_size: None,
            points: vec![
                AnnotationPoint { x: 5.0, y: 5.0 },
                AnnotationPoint { x: 25.0, y: 25.0 },
            ],
            text: None,
            font_size: None,
        }];
        render_annotations(&original, &edited, &first).expect("first render");
        let second = vec![
            first[0].clone(),
            ShotAnnotation {
                id: "second".to_string(),
                tool: "line".to_string(),
                color: "#0ea5e9".to_string(),
                stroke_width: Some(3),
                blur_pixel_size: None,
                points: vec![
                    AnnotationPoint { x: 50.0, y: 10.0 },
                    AnnotationPoint { x: 70.0, y: 10.0 },
                ],
                text: None,
                font_size: None,
            },
        ];
        render_annotations(&original, &edited, &second).expect("second render");
        let output = image::open(&edited).expect("open edited image").to_rgba8();
        assert_ne!(*output.get_pixel(60, 10), Rgba([255, 255, 255, 255]));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn write_thumbnail_creates_preview_png() {
        let id = now_id();
        let root = std::env::temp_dir().join(format!("atrisshot-thumb-test-{id}"));
        fs::create_dir_all(&root).expect("create test directory");
        let original = root.join("original.png");
        let mut image = RgbaImage::new(128, 72);
        for pixel in image.pixels_mut() {
            *pixel = Rgba([12, 18, 28, 255]);
        }
        image.save(&original).expect("write original");
        let thumbnail = write_thumbnail(&original, &id).expect("write thumbnail");
        assert!(thumbnail.exists());
        assert_eq!(thumbnail.parent().unwrap().file_name().unwrap(), "_preview");
        assert!(fs::metadata(&thumbnail).expect("thumbnail metadata").len() > 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn capture_record_does_not_deadlock_with_overlay_stack_count_lookup() {
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let store = ShotStore::default();
            let entry = sample_history_entry("shot-1");
            let result = record_captured_entry_in_store(&store, entry, 10, None)
                .map(|(_, _, count)| (count, overlay_stack_count_from_store(&store)));
            let _ = tx.send(result);
        });
        let (recorded_count, overlay_count) = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("recording captured entry and reading overlay count must not deadlock")
            .expect("store record must succeed");
        assert_eq!(recorded_count, 1);
        assert_eq!(overlay_count, 1);
    }

    #[test]
    fn capture_record_preserves_disk_history_and_tracks_uncapped_overlay_count() {
        let store = ShotStore::default();
        let initial = (1..=6)
            .map(|idx| sample_history_entry(&format!("disk-{idx}")))
            .collect::<Vec<_>>();
        let (snapshot, pruned, recorded_count) = record_captured_entry_in_store(
            &store,
            sample_history_entry("new-shot"),
            6,
            Some(initial),
        )
        .expect("record with disk history");
        assert_eq!(snapshot.len(), 6);
        assert_eq!(snapshot[0].id, "new-shot");
        assert_eq!(pruned.len(), 1);
        assert_eq!(recorded_count, 6);
        assert_eq!(overlay_stack_count_from_store(&store), 6);
    }

    #[test]
    fn overlay_visible_capacity_scales_with_monitor_height() {
        assert_eq!(overlay_visible_capacity(180), 1);
        assert_eq!(overlay_visible_capacity(400), 2);
        assert_eq!(overlay_visible_capacity(1032), 5);
        assert_eq!(overlay_visible_capacity(1392), 7);
        assert_eq!(overlay_visible_capacity(2112), 11);
    }

    #[test]
    fn crop_from_virtual_image_handles_negative_virtual_coordinates() {
        let mut image = RgbaImage::from_pixel(300, 200, Rgba([10, 20, 30, 255]));
        image.put_pixel(150, 75, Rgba([200, 100, 50, 255]));
        let bounds = VirtualDisplayBounds {
            x: -100,
            y: -50,
            width: 300,
            height: 200,
        };
        let region = CaptureRegion {
            display_id: "virtual".to_string(),
            x: 40,
            y: 20,
            width: 20,
            height: 20,
        };
        let cropped = crop_from_virtual_image(&image, &bounds, &region)
            .expect("crop from virtual desktop image");
        assert_eq!(cropped.width(), 20);
        assert_eq!(cropped.height(), 20);
        assert_eq!(*cropped.get_pixel(10, 5), Rgba([200, 100, 50, 255]));

        let outside = CaptureRegion {
            display_id: "outside".to_string(),
            x: 500,
            y: 500,
            width: 10,
            height: 10,
        };
        assert!(crop_from_virtual_image(&image, &bounds, &outside).is_err());
    }

    #[test]
    fn capture_and_overlay_settings_json_parsers_apply_defaults_and_clamps() {
        assert_eq!(overlay_display_id_from_settings_json("{}"), "primary");
        assert_eq!(overlay_corner_from_settings_json("{}"), "bottom-left");
        assert!(freeze_screen_from_settings_json("{}"));
        assert_eq!(capture_delay_ms_from_settings_json("{}"), 0);

        let custom = r#"{
            "shotSettings": {
                "overlayDisplayId": "capture-42",
                "overlayCorner": "top-right",
                "freezeScreenOnCapture": false,
                "captureDelayMs": 2500
            }
        }"#;
        assert_eq!(overlay_display_id_from_settings_json(custom), "capture-42");
        assert_eq!(overlay_corner_from_settings_json(custom), "top-right");
        assert!(!freeze_screen_from_settings_json(custom));
        assert_eq!(capture_delay_ms_from_settings_json(custom), 2500);

        let clamped = r#"{ "shotSettings": { "captureDelayMs": 999999 } }"#;
        assert_eq!(capture_delay_ms_from_settings_json(clamped), 10_000);
        assert_eq!(
            overlay_visibility_mode_from_settings_json("{}"),
            "edge-auto-hide"
        );
        assert_eq!(
            overlay_visibility_mode_from_settings_json(
                r#"{ "shotSettings": { "overlayVisibilityMode": "always-visible" } }"#
            ),
            "always-visible"
        );
        assert_eq!(
            overlay_visibility_mode_from_settings_json(
                r#"{ "shotSettings": { "overlayVisibilityMode": "shortcut-only" } }"#
            ),
            "shortcut-only"
        );
    }

    #[test]
    fn overlay_edge_hot_zone_and_flush_expanded_geometry_have_no_dead_gap() {
        let wa_pos = PhysicalPosition { x: 0, y: 0 };
        let wa_size = PhysicalSize {
            width: 1920,
            height: 1040,
        };
        let win_size = PhysicalSize {
            width: 274,
            height: 386,
        };

        let left_pos =
            overlay_position_in_work_area("bottom-left", &wa_pos, &wa_size, &win_size, 1.0);
        assert_eq!(left_pos.x, 0);
        assert!(cursor_in_overlay_edge_zone(
            (0, 500),
            "bottom-left",
            &wa_pos,
            &wa_size,
            1.0
        ));
        assert!(cursor_in_overlay_edge_zone(
            (5, 500),
            "bottom-left",
            &wa_pos,
            &wa_size,
            1.0
        ));
        assert!(!cursor_in_overlay_edge_zone(
            (6, 500),
            "bottom-left",
            &wa_pos,
            &wa_size,
            1.0
        ));
        assert!(!cursor_in_overlay_edge_zone(
            (200, 500),
            "bottom-left",
            &wa_pos,
            &wa_size,
            1.0
        ));
        assert!(cursor_in_expanded_overlay_zone(
            (0, left_pos.y + 10),
            &left_pos,
            &win_size,
            16
        ));
        assert!(!cursor_in_expanded_overlay_zone(
            (400, left_pos.y + 10),
            &left_pos,
            &win_size,
            16
        ));

        let right_pos =
            overlay_position_in_work_area("bottom-right", &wa_pos, &wa_size, &win_size, 1.0);
        assert_eq!(right_pos.x, 1920 - 274);
        assert!(cursor_in_overlay_edge_zone(
            (1919, 500),
            "bottom-right",
            &wa_pos,
            &wa_size,
            1.0
        ));
        assert!(!cursor_in_overlay_edge_zone(
            (1900, 500),
            "bottom-right",
            &wa_pos,
            &wa_size,
            1.0
        ));
    }

    #[test]
    fn custom_save_folder_capture_path_round_trip() {
        let id = now_id();
        let custom_root = std::env::temp_dir().join(format!("atrisshot-custom-save-{id}"));
        let resolved = validate_custom_save_folder(custom_root.to_str().expect("utf8 temp path"))
            .expect("validate custom save folder");
        let shot_path = resolved.join(format!("atrisshot-{id}.png"));
        let mut image = RgbaImage::new(64, 64);
        for pixel in image.pixels_mut() {
            *pixel = Rgba([30, 90, 140, 255]);
        }
        image.save(&shot_path).expect("save shot to custom folder");
        let thumb_path = write_thumbnail(&shot_path, &id).expect("write custom thumbnail");
        let mut entry = sample_history_entry(&id);
        entry.original_path = display_path(&shot_path);
        entry.thumbnail_path = Some(display_path(&thumb_path));
        let tracked = history_entry_file_paths(&entry);
        assert!(tracked
            .iter()
            .any(|p| p.ends_with(format!("atrisshot-{id}.png"))));
        assert!(thumb_path.exists());
        let _ = fs::remove_dir_all(custom_root);
    }

    fn sample_history_entry(id: &str) -> ShotHistoryEntry {
        ShotHistoryEntry {
            id: id.to_string(),
            created_at: "2026-06-30T00:00:00.000Z".to_string(),
            mode: "display".to_string(),
            original_path: format!("C:\\tmp\\{id}.png"),
            edited_path: None,
            thumbnail_path: None,
            width: 120,
            height: 80,
            display_name: "Primary".to_string(),
            region: CaptureRegion {
                display_id: "primary".to_string(),
                x: 0,
                y: 0,
                width: 120,
                height: 80,
            },
            annotations_count: 0,
            edit_revision: 0,
            annotations: Vec::new(),
        }
    }
}
