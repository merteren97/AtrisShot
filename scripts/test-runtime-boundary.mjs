import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

async function readFirstExisting(...urls) {
  for (const url of urls) {
    try {
      return await readFile(url, "utf8");
    } catch (error) {
      if (error?.code !== "ENOENT") throw error;
    }
  }
  throw new Error(`None of the expected files exist: ${urls.map((url) => url.pathname).join(", ")}`);
}

const rust = await readFile(
  new URL("../apps/desktop/src-tauri/src/lib.rs", import.meta.url),
  "utf8",
);
const authClient = await readFile(
  new URL("../apps/desktop/src/lib/auth-client.ts", import.meta.url),
  "utf8",
);
const authHook = await readFile(
  new URL("../apps/desktop/src/hooks/use-auth-session.ts", import.meta.url),
  "utf8",
);
const nativeAuth = await readFile(
  new URL("../apps/desktop/src-tauri/src/auth.rs", import.meta.url),
  "utf8",
);
const tauriConfig = JSON.parse(
  await readFile(new URL("../apps/desktop/src-tauri/tauri.conf.json", import.meta.url), "utf8"),
);
const tauriCapability = JSON.parse(
  await readFile(new URL("../apps/desktop/src-tauri/capabilities/default.json", import.meta.url), "utf8"),
);
const mainUiCapability = JSON.parse(
  await readFile(new URL("../apps/desktop/src-tauri/capabilities/main-ui.json", import.meta.url), "utf8"),
);
const overlayDragCapability = JSON.parse(
  await readFile(new URL("../apps/desktop/src-tauri/capabilities/overlay-drag.json", import.meta.url), "utf8"),
);
const shotCore = await readFile(
  new URL("../packages/shot-core/src/index.ts", import.meta.url),
  "utf8",
);
const tauriExportScript = await readFile(
  new URL("../apps/desktop/scripts/build-tauri-export.mjs", import.meta.url),
  "utf8",
);

assert.match(rust, /app_data_dir/);
assert.match(rust, /Shot path must stay inside the AtrisShot data directory/);
assert.match(rust, /access\.require_access\(\)\?/);
assert.match(rust, /show_capture_overlay/);
assert.match(rust, /Screen::all/);
assert.match(rust, /read_shot_data_url/);
assert.match(rust, /fn latest_shot/);
assert.match(rust, /latest_shot,/);
assert.match(rust, /virtual_display_bounds/);
assert.match(rust, /window_target_at_cursor/);
assert.match(rust, /EnumWindows/);
assert.doesNotMatch(rust, /WindowFromPoint/);
assert.match(rust, /WDA_EXCLUDEFROMCAPTURE/);
assert.match(rust, /DwmFlush/);
assert.match(rust, /capture_virtual_region/);
assert.match(rust, /fn draw_ellipse/);
assert.match(rust, /"ellipse" => draw_ellipse/);
assert.doesNotMatch(rust, /"rectangle" \| "ellipse" => draw_rect/);
assert.match(rust, /fn draw_filled_triangle/);
assert.match(rust, /head_length = .*distance \* 0\.45/);
assert.match(rust, /include_bytes!\("\.\.\/\.\.\/public\/brand\/NotoSans-Regular\.ttf"\)/);
assert.match(rust, /struct RegisteredShortcuts/);
assert.match(rust, /fn active_shortcut/);
assert.match(rust, /fn shortcut_is_distinct/);
assert.doesNotMatch(rust, /character\.to_ascii_uppercase\(\)/);
assert.match(tauriExportScript, /brand\/NotoSans-Regular\.ttf/);
assert.match(tauriExportScript, /copyFile\(source, destination\)/);
assert.match(rust, /shortcut_from_settings_json/);
assert.match(rust, /shortcut_from_settings_file/);
assert.match(rust, /display_path/);
assert.match(rust, /register_capture_shortcut\(app\.handle\(\), &startup_shortcut\)/);
assert.match(rust, /"shotSettings"/);
assert.match(rust, /tray_by_id\("main-tray"\)/);
assert.match(rust, /if let Err\(error\) = tray\.build\(app\)/);
assert.doesNotMatch(rust, /ok_or\("AtrisShot tray icon is unavailable\."\)/);
assert.match(rust, /AtrisShot'u Aç/);
assert.match(rust, /Ekran Görüntüsü Al/);
assert.match(rust, /Sonucu Göster/);
assert.match(rust, /Çıkış/);
assert.doesNotMatch(rust, /AÃ|GÃ|Ã‡|Ä±|Å/);
assert.doesNotMatch(rust, /microphone|transcribe_audio|model_path|engine_path|127\.0\.0\.1:0/i);
assert.match(authClient, /\/api\/desktop\/v1\/auth\/login/);
assert.match(authClient, /\/api\/desktop\/v1\/auth\/refresh/);
assert.match(authClient, /\/api\/desktop\/v1\/auth\/logout/);
assert.match(authClient, /accessTokenExpiresAt/);
assert.match(authClient, /authorizeProductAccess/);
assert.match(authClient, /24 \* 60 \* 60 \* 1000/);
assert.match(authClient, /hasProductAccess/);
assert.match(authClient, /rememberSession/);
assert.match(authClient, /else await nativeRuntime\.deleteRefreshToken\(\)/);
assert.match(authClient, /memoryAccessToken/);
assert.match(authClient, /memoryRefreshToken/);
assert.match(authClient, /export async function refreshSession/);
assert.match(authHook, /refreshSession/);
assert.match(authHook, /ACCESS_REFRESH_LEAD_MS/);
assert.match(authHook, /REFRESH_RETRY_DELAY_MS/);
assert.match(nativeAuth, /session_expires_at_ms/);
assert.match(nativeAuth, /allowed_until_ms\.min\(session_expires_at_ms\)/);
assert.doesNotMatch(authClient, /localStorage\.setItem\([^)]*token/i);
assert.doesNotMatch(authClient, /Premium or Admin/);
assert.match(nativeAuth, /keyring::Entry/);
assert.match(nativeAuth, /com\.atrishub\.shot/);
assert.equal(tauriConfig.app.windows.some((window) => window.label === "overlay" && window.visible === false && window.focus === false), true);
assert.equal(tauriConfig.app.windows.some((window) => window.label === "capture" && window.visible === false && window.focus === false), true);
assert.equal(tauriConfig.app.windows.some((window) => window.label === "editor" && window.url === "/editor" && window.visible === false && window.focus === false), true);
assert.equal(tauriCapability.windows.includes("editor"), true);
assert.equal(tauriCapability.permissions.includes("dialog:allow-open"), false);
assert.equal(tauriCapability.permissions.includes("dialog:allow-ask"), false);
assert.deepEqual(mainUiCapability.windows, ["main"]);
assert.equal(mainUiCapability.permissions.includes("dialog:allow-open"), true);
assert.equal(mainUiCapability.permissions.includes("dialog:allow-ask"), true);
assert.deepEqual(overlayDragCapability.windows, ["overlay"]);
assert.equal(overlayDragCapability.permissions.includes("drag:allow-start-drag"), true);
assert.match(JSON.stringify(tauriConfig.plugins.updater.endpoints), /shot\.atrishub\.com/);
assert.match(shotCore, /clipboardMode: "off"/);
assert.match(shotCore, /overlayVisibilityMode: "edge-auto-hide"/);
assert.match(shotCore, /overlayShortcut: "Ctrl\+Shift\+O"/);
assert.match(shotCore, /overlayDisplayId: "primary"/);
assert.match(shotCore, /freezeScreenOnCapture: true/);

const publicServer = await readFile(
  new URL("../services/public-server/src/server.ts", import.meta.url),
  "utf8",
);
const releaseProxy = await readFile(new URL("../services/public-server/src/release-proxy.ts", import.meta.url), "utf8");
const releaseProxyTest = await readFile(new URL("../services/public-server/src/test-release-proxy.ts", import.meta.url), "utf8");
const releaseWorkflow = await readFile(new URL("../.github/workflows/release.yml", import.meta.url), "utf8");
const validateWorkflow = await readFile(new URL("../.github/workflows/validate.yml", import.meta.url), "utf8");
const workflowSources = [releaseWorkflow, validateWorkflow].join("\n");
assert.match(publicServer, /createReleaseRouter/);
assert.match(publicServer, /trust proxy/);
assert.match(releaseProxy, /resolvePublicBaseUrl/);
assert.match(releaseProxy, /x-forwarded-host/);
assert.match(releaseProxyTest, /localhost env must not leak into production updater metadata/);
assert.doesNotMatch(publicServer, /PrismaClient|JWT_SECRET|component|microphone|transcribe/i);
assert.doesNotMatch(workflowSources, /COMPONENT_|component-production|Release AtrisShot Components|R2_|shot-components|voice-components/i);
assert.match(releaseWorkflow, /run-name: Release AtrisShot \$\{\{ inputs\.release_version \}\}/);

const landing = await readFile(new URL("../apps/landing/app/page.tsx", import.meta.url), "utf8");
const landingCopy = await readFile(new URL("../apps/landing/lib/landing-copy.ts", import.meta.url), "utf8");
const landingSources = `${landing}\n${landingCopy}`;
assert.match(landing, /\/api\/releases\/download-platform\//);
for (const target of ["windows-x86_64", "linux-x86_64"]) {
  assert.match(landing, new RegExp(target));
}
assert.match(landingCopy, /macOS packages will return|macOS paketi/);
assert.match(landingSources, /Focused capture|Odaklı yakalama/);
assert.doesNotMatch(landingSources, /Select display|Click a display|select a full display/i);
assert.doesNotMatch(landingSources, /\/api\/auth|nativeRuntime/i);

const nativeRuntime = await readFile(
  new URL("../apps/desktop/src/lib/native-runtime.ts", import.meta.url),
  "utf8",
);
const shotImageCache = await readFile(
  new URL("../apps/desktop/src/lib/shot-image-cache.ts", import.meta.url),
  "utf8",
);
const uiPreferences = await readFile(
  new URL("../apps/desktop/src/lib/ui-preferences.tsx", import.meta.url),
  "utf8",
);
const authShell = await readFile(
  new URL("../apps/desktop/src/components/auth-shell.tsx", import.meta.url),
  "utf8",
);
const languagePicker = await readFile(
  new URL("../apps/desktop/src/components/language-picker.tsx", import.meta.url),
  "utf8",
);
const shotHistory = await readFile(
  new URL("../apps/desktop/src/lib/shot-history.ts", import.meta.url),
  "utf8",
);
const workspace = await readFile(
  new URL("../apps/desktop/src/components/shot-workspace.tsx", import.meta.url),
  "utf8",
);
const captureOverlay = await readFile(
  new URL("../apps/desktop/src/app/capture-overlay/page.tsx", import.meta.url),
  "utf8",
);
const resultOverlay = await readFile(
  new URL("../apps/desktop/src/app/overlay/page.tsx", import.meta.url),
  "utf8",
);
const editorPage = await readFile(
  new URL("../apps/desktop/src/app/editor/page.tsx", import.meta.url),
  "utf8",
);
const editorWindow = await readFile(
  new URL("../apps/desktop/src/components/shot-editor-window.tsx", import.meta.url),
  "utf8",
);
const settingsPanel = await readFile(
  new URL("../apps/desktop/src/components/settings-panel.tsx", import.meta.url),
  "utf8",
);
assert.match(nativeRuntime, /readShotDataUrl/);
assert.match(nativeRuntime, /latestShot/);
assert.match(nativeRuntime, /windowTargetAtCursor/);
assert.match(nativeRuntime, /openEditorWindow/);
assert.match(nativeRuntime, /open_editor_window/);
assert.match(nativeRuntime, /hideEditorWindow/);
assert.match(nativeRuntime, /hide_editor_window/);
assert.match(nativeRuntime, /onEditorShotRequested/);
assert.match(nativeRuntime, /editor-shot-requested/);
assert.match(nativeRuntime, /mode: EditorOpenMode/);
assert.match(nativeRuntime, /storeRefreshToken/);
assert.match(nativeRuntime, /onCaptureOverlayOpened/);
assert.match(nativeRuntime, /capture-overlay-opened/);
assert.match(nativeRuntime, /CaptureOverlayOpenedPayload/);
assert.match(nativeRuntime, /ShotHistoryEvent/);
assert.match(nativeRuntime, /onResultOverlayOpened/);
assert.match(nativeRuntime, /result-overlay-opened/);
assert.match(nativeRuntime, /chooseSaveFolder/);
assert.match(nativeRuntime, /copyShotImage/);
assert.match(nativeRuntime, /startShotDrag/);
assert.match(nativeRuntime, /@crabnebula\/tauri-plugin-drag/);
assert.match(nativeRuntime, /saveOverlayShortcut/);
assert.match(nativeRuntime, /setOverlayPresentation/);
assert.match(nativeRuntime, /repositionOverlay/);
assert.match(nativeRuntime, /getOverlayMetrics/);
assert.match(nativeRuntime, /onOverlayMetricsChanged/);
assert.match(nativeRuntime, /getFrozenCaptureFrame/);
assert.match(nativeRuntime, /refreshCaptureOverlay/);
assert.match(nativeRuntime, /onResultOverlayToggleRequested/);
assert.match(nativeRuntime, /onResultOverlayEdgeReveal/);
assert.match(nativeRuntime, /onResultOverlayPointerLeft/);
assert.match(nativeRuntime, /onCaptureUnavailable/);
assert.match(nativeRuntime, /deleteShots/);
assert.match(nativeRuntime, /confirmAction/);
assert.match(nativeRuntime, /@tauri-apps\/plugin-dialog/);
assert.doesNotMatch(nativeRuntime, /convertFileSrc|fileUrl/);
assert.match(shotImageCache, /MAX_CONCURRENT_READS = 2/);
assert.match(shotImageCache, /MAX_CACHED_IMAGES = 24/);
assert.match(shotImageCache, /MAX_CACHED_DATA_URL_CHARS = 12_000_000/);
assert.match(shotImageCache, /MAX_CACHED_TOTAL_CHARS = 48_000_000/);
assert.match(shotImageCache, /priority: "high" \| "normal"/);
assert.match(shotImageCache, /pending\.get\(key\)/);
assert.match(shotImageCache, /queue\.unshift\(task\)/);
assert.match(workspace, /getShotImageDataUrl/);
assert.match(workspace, /IntersectionObserver/);
assert.match(workspace, /rootMargin: "320px 0px"/);
assert.match(workspace, /content-visibility:auto/);
assert.match(workspace, /transition-colors duration-150/);
assert.match(workspace, /HistoryWorkspace/);
assert.match(workspace, /Selected screenshot/);
assert.match(workspace, /selectedEntryIds/);
assert.match(workspace, /onDeleteSelected/);
assert.match(workspace, /deleteSelectedHistoryEntries/);
assert.match(workspace, /deleteShotHistoryEntries/);
assert.match(workspace, /onToggleAll/);
assert.match(workspace, /confirmAction/);
assert.match(shotHistory, /nativeRuntime\.deleteShots\(uniqueIds\)/);
assert.match(workspace, /grid-cols-\[300px_1fr\]/);
assert.match(workspace, /aspect-video w-full/);
assert.match(workspace, /screen: "Screen"/);
assert.match(workspace, /screenPrefix/);
assert.doesNotMatch(workspace, /<Badge className="rounded-full px-2 text-\[10px\]">\{modeLabel\(entry\.mode, text\)\}<\/Badge>/);
assert.doesNotMatch(workspace, /onClear=\{\(\) => void clearHistoryEntries\(\)\}/);
assert.doesNotMatch(workspace, /Open capture overlay|settings\.shortcut\.replaceAll/);
assert.match(workspace, /formatShotDate/);
assert.match(workspace, /Date unavailable/);
assert.match(workspace, /cleanDisplayName/);
assert.match(workspace, /pathParts/);
assert.match(workspace, /modeLabel/);
assert.match(workspace, /openEditorWindow\(entry\.id\)/);
assert.doesNotMatch(workspace, /section: "editor"/);
assert.doesNotMatch(workspace, /setActiveSection\("editor"\)/);
assert.doesNotMatch(workspace, /function CapturePanel|function EditorPanel/);
assert.doesNotMatch(workspace, /Capture display|Display layout|click a display/);
assert.match(resultOverlay, /getShotImageDataUrl/);
assert.match(resultOverlay, /previewUrl/);
assert.doesNotMatch(resultOverlay, /nativeRuntime\.listShotHistory\(\)/);
assert.doesNotMatch(resultOverlay, /findAvailableOverlayEntries/);
assert.match(resultOverlay, /kind === "updated"/);
assert.match(resultOverlay, /entriesRef/);
assert.doesNotMatch(resultOverlay, /transitioning/);
assert.doesNotMatch(resultOverlay, /PanelLeftOpen/);
assert.doesNotMatch(resultOverlay, /PanelRightOpen/);
assert.match(resultOverlay, /presentation !== "expanded" \|\| entries\.length === 0/);
assert.match(resultOverlay, /onResultOverlayOpened/);
assert.match(resultOverlay, /onResultOverlayEdgeReveal/);
assert.match(resultOverlay, /onResultOverlayPointerLeft/);
assert.doesNotMatch(resultOverlay, /MAX_OVERLAY_ENTRIES = 5/);
assert.match(resultOverlay, /computeOverlayCapacity/);
assert.match(resultOverlay, /visibleEntries/);
assert.match(resultOverlay, /hiddenCount/);
assert.match(resultOverlay, /DISMISSED_OVERLAY_CAP = 200/);
assert.match(resultOverlay, /getOverlayMetrics/);
assert.match(resultOverlay, /onOverlayMetricsChanged/);
assert.match(resultOverlay, /settings\.overlayDisplayId/);
assert.match(resultOverlay, /dismissed-overlay-entries/);
assert.match(resultOverlay, /sessionStorage/);
assert.match(resultOverlay, /dismissedEntryIdsRef/);
assert.match(resultOverlay, /persistDismissedOverlayIds/);
assert.match(resultOverlay, /upsertOverlayEntry/);
assert.match(resultOverlay, /h-\[175px\] w-\[250px\]/);
assert.match(resultOverlay, /flex-col gap-3/);
assert.match(resultOverlay, /border border-border\/75 bg-card\/95/);
assert.match(resultOverlay, /object-cover object-center/);
assert.doesNotMatch(resultOverlay, /object-fill/);
assert.doesNotMatch(resultOverlay, /backdrop-blur/);
assert.match(resultOverlay, /setOverlayPresentation\(entries\.length/);
assert.match(resultOverlay, /startShotDrag\(displayPath, previewUrl\)/);
assert.match(resultOverlay, /SHOT_DRAG_THRESHOLD_PX/);
assert.match(resultOverlay, /onPointerMove/);
assert.match(resultOverlay, /openEditorWindow\(entryId, "preview"\)/);
assert.match(resultOverlay, /result === "Dropped"/);
assert.match(resultOverlay, /event\.dataTransfer\.dropEffect !== "none"/);
assert.match(resultOverlay, /group-hover:opacity-100 group-focus-within:opacity-100/);
assert.match(resultOverlay, /openEditorWindow\(entryId\)/);
assert.doesNotMatch(resultOverlay, /emitEditShotRequested|openMainWindow/);
assert.match(resultOverlay, /data-shot-drag/);
assert.match(resultOverlay, /dataTransfer\.setData\("text\/plain", displayPath\)/);
assert.match(resultOverlay, /closest\("button,\[data-shot-drag\]"\)/);
assert.match(resultOverlay, /AUTO_HIDE_DELAY_MS = 4_000/);
assert.match(resultOverlay, /settings\.overlayVisibilityMode === "always-visible"/);
assert.match(resultOverlay, /settings\.overlayVisibilityMode === "shortcut-only"/);
assert.match(captureOverlay, /windowTargetAtCursor/);
assert.match(captureOverlay, /listDisplays\(\)/);
assert.match(captureOverlay, /displayForRegion/);
assert.match(captureOverlay, /displayForPoint/);
assert.match(captureOverlay, /clampRegionToVirtualBounds/);
assert.match(captureOverlay, /onCaptureOverlayOpened/);
assert.match(captureOverlay, /CaptureOverlayOpenedPayload/);
assert.match(captureOverlay, /topologyReady/);
assert.match(captureOverlay, /setVirtualBounds/);
assert.match(captureOverlay, /payload\.displays/);
assert.match(captureOverlay, /hideCaptureOverlay/);
assert.match(captureOverlay, /showCaptureOverlay/);
assert.match(captureOverlay, /CaptureDimmer/);
assert.match(captureOverlay, /scale\.x/);
assert.match(captureOverlay, /event\.key === "Enter"/);
assert.match(captureOverlay, /getFrozenCaptureFrame/);
assert.match(captureOverlay, /refreshCaptureOverlay/);
assert.match(captureOverlay, /frozenFrameUrl/);
assert.match(captureOverlay, /overlayDisplayId: settings\.overlayDisplayId/);
assert.match(captureOverlay, /Move over a window, click to capture it, or drag a region/);
assert.doesNotMatch(captureOverlay, /setHoverRegion\(region\);\s*setHoverTouched\(false\)|focusedWindowRegion/);
assert.doesNotMatch(captureOverlay, /Click to capture focused window|Click to capture this screen/);
assert.match(uiPreferences, /function syncTrayLocale/);
assert.match(uiPreferences, /setTrayLocale\(locale\)\.catch\(\(\) => undefined\)/);
assert.match(uiPreferences, /Atris oturumu doğrulanıyor/);
assert.match(uiPreferences, /Atris hesabınla giriş yap/);
assert.match(uiPreferences, /Güncellemeyi kur/);
assert.doesNotMatch(uiPreferences, /Ã|Ä|Å|Â|�/);
assert.match(settingsPanel, /Türkçe/);
assert.match(settingsPanel, /Görünüm ve dil/);
assert.match(settingsPanel, /Kaydetme klasörü/);
assert.match(settingsPanel, /chooseSaveFolder/);
assert.match(settingsPanel, /Klasör seç/);
assert.match(settingsPanel, /overlayDisplayId/);
assert.match(settingsPanel, /repositionOverlay/);
assert.match(settingsPanel, /freezeScreenOnCapture/);
assert.doesNotMatch(settingsPanel, /Ã|Ä|Å|Â|�/);

assert.match(editorPage, /ShotEditorWindow/);
assert.match(editorWindow, /ToolRail/);
assert.match(editorWindow, /ContextToolbar/);
assert.match(editorWindow, /data-editor-inline-text/);
assert.match(editorWindow, /normalizeAnnotations/);
assert.match(editorWindow, /cloneAnnotations/);
assert.match(editorWindow, /undoStack/);
assert.match(editorWindow, /event\.key\.toLowerCase\(\) === "z"/);
assert.match(editorWindow, /event\.key\.toLowerCase\(\) === "c"/);
assert.match(editorWindow, /event\.key\.toLowerCase\(\) === "v"/);
assert.match(editorWindow, /copiedAnnotationRef/);
assert.match(editorWindow, /crypto\.randomUUID\(\)/);
assert.match(editorWindow, /event\.key === "Enter"/);
assert.match(editorWindow, /event\.key === "Delete"/);
assert.match(editorWindow, /beginPan/);
assert.match(editorWindow, /event\.button === 1/);
assert.match(editorWindow, /activeTool === "select"/);
assert.match(editorWindow, /stageRef/);
assert.match(editorWindow, /computeFitCamera/);
assert.match(editorWindow, /"resize-start"/);
assert.match(editorWindow, /resizeTextAnnotation/);
assert.match(editorWindow, /distanceToSegment/);
assert.match(editorWindow, /data-editor-hit/);
assert.match(editorWindow, /type EditorTool = "select"/);
assert.match(editorWindow, /useState<EditorTool>\("select"\)/);
assert.match(editorWindow, /MIN_DRAW_DISTANCE/);
assert.match(editorWindow, /pendingDraw/);
assert.match(editorWindow, /annotationsDirty/);
assert.match(editorWindow, /entryLoadToken/);
assert.match(editorWindow, /onDoubleClick=\{isText \? onTextEdit : undefined\}/);
assert.match(editorWindow, /resizeTextBounds/);
assert.match(editorWindow, /setAnnotations\(next\?\.annotations \?\? \[\]\)/);
assert.match(editorWindow, /Pixel size/);
assert.match(editorWindow, /backgroundSize/);
assert.match(editorWindow, /backdropFilter/);
assert.doesNotMatch(editorWindow, /border-2 bg-background\/15/);
assert.doesNotMatch(editorWindow, /isText \? annotation\.text \|\| "Text" : annotation\.tool/);
assert.match(editorWindow, /showOverlay/);
assert.match(editorWindow, /hideEditorWindow/);
assert.match(editorWindow, /getShotImageDataUrl/);
assert.match(editorWindow, /onEditorShotRequested/);
assert.match(editorWindow, /Click canvas to write/);
assert.match(editorWindow, /formatPathForDisplay/);
assert.match(rust, /fn open_editor_window/);
assert.match(rust, /fn hide_editor_window/);
assert.match(rust, /center_window/);
assert.match(rust, /editor-shot-requested/);
assert.match(rust, /capture-overlay-opened/);
assert.match(rust, /configure_capture_exclusion/);
assert.match(rust, /capturable_screens\(\)/);
assert.match(rust, /virtual_display_bounds\(&display_list\)/);
assert.match(rust, /window_target_at_cursor_native/);
assert.match(rust, /hide_internal_windows_for_capture/);
assert.match(rust, /restore_internal_windows_after_capture/);
assert.match(rust, /result-overlay-opened/);
assert.match(rust, /fn copy_shot_image/);
assert.match(rust, /fn set_overlay_presentation/);
assert.doesNotMatch(rust, /item_count\.clamp\(1, 5\)/);
assert.match(rust, /fn overlay_visible_capacity/);
assert.match(rust, /item_count\.clamp\(1, visible_capacity\)/);
assert.match(rust, /fn resolve_overlay_monitor/);
assert.match(rust, /fn reposition_overlay/);
assert.match(rust, /fn get_overlay_metrics/);
assert.match(rust, /struct FrozenCaptureState/);
assert.match(rust, /fn get_frozen_capture_frame/);
assert.match(rust, /fn refresh_capture_overlay/);
assert.match(rust, /CAPTUREBLT/);
assert.match(rust, /fn crop_from_virtual_image/);
assert.match(rust, /WDA_NONE/);
assert.match(rust, /HWND_TOPMOST/);
assert.match(rust, /struct CaptureOverlayOpeningGuard/);
assert.match(rust, /struct OverlayEdgeWatcher/);
assert.match(rust, /fn hide_overlay_window/);
assert.match(rust, /ShowWindow\(hwnd\.0 as _, SW_HIDE\)/);
assert.match(rust, /fn cursor_in_overlay_edge_zone/);
assert.match(rust, /result-overlay-edge-reveal/);
assert.match(rust, /result-overlay-pointer-left/);
assert.doesNotMatch(rust, /\(36\.0, 72\.0\)/);
assert.match(rust, /target_size/);
assert.match(rust, /window\.scale_factor\(\)/);
assert.match(rust, /ShotHistoryEvent/);
assert.match(rust, /kind: "created"/);
assert.match(rust, /kind: "updated"/);
assert.match(rust, /CaptureOverlayOpenedPayload/);
assert.match(rust, /displays: display_list/);
assert.match(rust, /fn save_overlay_shortcut/);
assert.match(rust, /fn toggle_overlay/);
assert.match(rust, /fn restore_main_window/);
assert.match(rust, /capture-unavailable/);
assert.match(rust, /"no-display"/);
assert.match(rust, /"overlay-unavailable"/);
assert.match(rust, /"capture-failed"/);
assert.match(rust, /fn delete_shots/);
assert.match(rust, /"open-editor" => open_editor_window/);
assert.match(rust, /tauri_plugin_dialog::init/);
assert.match(rust, /tauri_plugin_drag::init/);
assert.match(rust, /tauri_plugin_single_instance::init/);
assert.ok(
  rust.indexOf("tauri_plugin_single_instance::init") <
    rust.indexOf("tauri_plugin_clipboard_manager::init"),
  "single-instance plugin must be registered before other plugins",
);
assert.match(rust, /window\.unminimize\(\)/);
assert.match(rust, /window\.show\(\)/);
assert.match(rust, /window\.set_focus\(\)/);
assert.match(rust, /ensure_window_on_screen/);
assert.match(rust, /window\.label\(\), "main" \| "editor"/);
assert.doesNotMatch(rust, /unwrap_or\("NOTE"\)/);
assert.match(rust, /pixelate_region\([\s\S]*annotation\.blur_pixel_size\.unwrap_or\(stroke_width\)/);
assert.match(rust, /annotations: Vec<ShotAnnotation>/);
assert.match(rust, /#\[serde\(default\)\][\s\S]*annotations: Vec<ShotAnnotation>/);
assert.match(rust, /entry\.annotations = annotations/);
assert.match(rust, /edit_revision = entry\.edit_revision\.saturating_add\(1\)/);
assert.match(rust, /blur_pixel_size: Option<u32>/);
assert.match(editorWindow, /editRevision/);
assert.match(editorWindow, /originalPath/);
assert.match(editorWindow, /spacePressed/);
assert.match(editorWindow, /translateAnnotation/);
assert.match(editorWindow, /selectedAnnotationIdRef/);
assert.match(editorWindow, /editInteractionRef/);
assert.match(editorWindow, /pendingDrawRef/);
assert.match(editorWindow, /drawingIdRef/);
assert.match(editorWindow, /data-editor-id/);
assert.match(editorWindow, /event\.detail > 1/);
assert.match(editorWindow, /onLostPointerCapture/);
assert.match(editorWindow, /displayScale/);
assert.match(editorWindow, /mode === "preview"/);
assert.match(editorWindow, /onModeChange/);
assert.match(rust, /stroke_width\.clamp\(4, 48\)/);
assert.match(rust, /shape_stroke_width_changes_rendered_pixels/);
assert.match(rust, /blur_pixel_size_changes_rendered_pixels/);
assert.match(rust, /annotation_text_preserves_case_and_unicode_glyphs/);
assert.match(editorWindow, /AtrisShotAnnotation/);
assert.match(editorWindow, /MAX_TEXT_FONT_SIZE|clampTextFontSize/);
assert.match(editorWindow, /markerUnits="userSpaceOnUse"/);
assert.match(rust, /remove_history_entry_files/);
assert.match(rust, /history_entry_file_cleanup_removes_original_edited_and_thumbnail/);
assert.match(authShell, /LanguagePicker/);
assert.match(authShell, /atrisshot-remember-session/);
assert.match(authShell, /auth\.login\(email, password, rememberSession\)/);
assert.match(languagePicker, /role="menuitemradio"/);
assert.match(uiPreferences, /rememberMe/);

const desktopTheme = await readFile(new URL("../apps/desktop/src/app/globals.css", import.meta.url), "utf8");
const landingTheme = await readFile(new URL("../apps/landing/app/globals.css", import.meta.url), "utf8");
const desktopLayout = await readFile(new URL("../apps/desktop/src/app/layout.tsx", import.meta.url), "utf8");
const landingLayout = await readFile(new URL("../apps/landing/app/layout.tsx", import.meta.url), "utf8");
const desktopManifest = await readFile(new URL("../apps/desktop/public/manifest.webmanifest", import.meta.url), "utf8");
const landingManifest = await readFile(new URL("../apps/landing/public/manifest.webmanifest", import.meta.url), "utf8");
const publicManifest = await readFirstExisting(
  new URL("../services/public-server/public/manifest.webmanifest", import.meta.url),
  new URL("../apps/landing/public/manifest.webmanifest", import.meta.url),
);
const themeSources = [
  desktopTheme,
  landingTheme,
  desktopLayout,
  landingLayout,
  desktopManifest,
  landingManifest,
  publicManifest,
].join("\n");

assert.match(desktopTheme, /--primary:\s*oklch\(0\.74 0\.15 75\)/);
assert.match(desktopTheme, /--accent:\s*oklch\(0\.33 0\.065 161\)/);
assert.match(landingTheme, /--primary:\s*oklch\(0\.74 0\.15 75\)/);
assert.match(landingTheme, /--accent:\s*oklch\(0\.33 0\.065 161\)/);
assert.match(themeSources, /themeColor:\s*"#121916"/);
assert.match(desktopManifest, /"theme_color": "#121916"/);
assert.match(landingManifest, /"theme_color": "#121916"/);
assert.match(publicManifest, /"theme_color": "#121916"/);
assert.doesNotMatch(themeSources, /#090C13|0\.72 0\.16 232|0\.68 0\.16 250|0\.52 0\.18 250|0\.67 0\.17 235/);

console.log("AtrisShot desktop/public runtime boundary checks passed.");
