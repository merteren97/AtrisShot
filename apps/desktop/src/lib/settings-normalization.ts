import type { ShotSettings } from "@atris-shot/shot-core";
import { DEFAULT_SHOT_SETTINGS } from "@atris-shot/shot-core";

const normalizeClipboardMode = (value: unknown): ShotSettings["clipboardMode"] =>
  value === "image" || value === "path" || value === "off" ? value : DEFAULT_SHOT_SETTINGS.clipboardMode;

const normalizeOverlayVisibilityMode = (value: unknown): ShotSettings["overlayVisibilityMode"] =>
  value === "always-visible" || value === "shortcut-only" ? value : DEFAULT_SHOT_SETTINGS.overlayVisibilityMode;

const normalizeOverlayDisplayId = (value: unknown): string => {
  if (typeof value !== "string") return DEFAULT_SHOT_SETTINGS.overlayDisplayId;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : DEFAULT_SHOT_SETTINGS.overlayDisplayId;
};

export function normalizeDesktopSettings(stored: Partial<ShotSettings>): ShotSettings {
  return {
    ...DEFAULT_SHOT_SETTINGS,
    ...stored,
    shortcut: stored.shortcut || DEFAULT_SHOT_SETTINGS.shortcut,
    saveFolder: stripWindowsVerbatimPath(stored.saveFolder || ""),
    clipboardMode: normalizeClipboardMode(stored.clipboardMode),
    overlayDisplayId: normalizeOverlayDisplayId(stored.overlayDisplayId),
    overlayVisibilityMode: normalizeOverlayVisibilityMode(stored.overlayVisibilityMode),
    overlayShortcut: stored.overlayShortcut || DEFAULT_SHOT_SETTINGS.overlayShortcut,
    freezeScreenOnCapture:
      typeof stored.freezeScreenOnCapture === "boolean"
        ? stored.freezeScreenOnCapture
        : DEFAULT_SHOT_SETTINGS.freezeScreenOnCapture,
    historyLimit: Math.max(10, Math.min(1000, Number(stored.historyLimit || DEFAULT_SHOT_SETTINGS.historyLimit))),
    captureDelayMs: Math.max(0, Math.min(10_000, Number(stored.captureDelayMs || DEFAULT_SHOT_SETTINGS.captureDelayMs))),
  };
}

export function stripWindowsVerbatimPath(value: string) {
  return value.replace(/^\\\\\?\\UNC\\/i, "\\\\").replace(/^\\\\\?\\/i, "");
}
