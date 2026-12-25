"use client";

import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type DragEvent,
  type MouseEvent,
  type PointerEvent,
} from "react";
import { Copy, Edit3, Image, PanelLeftClose, PanelLeftOpen, PanelRightOpen, X } from "lucide-react";
import type { ShotHistoryEntry, ShotSettings } from "@atris-shot/shot-core";
import { DEFAULT_SHOT_SETTINGS } from "@atris-shot/shot-core";
import { Button } from "@/components/ui/button";
import { loadDesktopSettings } from "@/lib/desktop-settings";
import { isNativeRuntime, nativeRuntime } from "@/lib/native-runtime";
import { getShotImageDataUrl } from "@/lib/shot-image-cache";
import { useUiPreferences } from "@/lib/ui-preferences";

const AUTO_HIDE_DELAY_MS = 4_000;
const POINTER_LEAVE_DELAY_MS = 500;
const SHOT_DRAG_THRESHOLD_PX = 7;
const OVERLAY_CARD_HEIGHT = 175;
const OVERLAY_CARD_GAP = 12;
const OVERLAY_CONTENT_PADDING = 24;
const DISMISSED_OVERLAY_CAP = 200;
const DISMISSED_OVERLAY_STORAGE_KEY = "atris-shot.dismissed-overlay-entries";

type PresentationState = "expanded" | "collapsed" | "hidden";

const overlayCopy = {
  en: {
    open: "Open quick preview",
    collapse: "Collapse quick preview",
    copyImage: "Copy image",
    edit: "Edit screenshot",
    dismiss: "Remove from quick preview",
    preview: "Screenshot preview",
    moreQueued: (count: number) => `+${count} more`,
    moreQueuedTitle: (count: number) => `${count} older screenshots queued`,
  },
  tr: {
    open: "Hızlı önizlemeyi aç",
    collapse: "Hızlı önizlemeyi daralt",
    copyImage: "Görüntüyü kopyala",
    edit: "Ekran görüntüsünü düzenle",
    dismiss: "Hızlı önizlemeden kaldır",
    preview: "Ekran görüntüsü önizlemesi",
    moreQueued: (count: number) => `+${count} daha`,
    moreQueuedTitle: (count: number) => `${count} eski ekran görüntüsü sırada`,
  },
} as const;

function readDismissedOverlayIds() {
  if (typeof window === "undefined") return new Set<string>();
  try {
    const parsed = JSON.parse(window.sessionStorage.getItem(DISMISSED_OVERLAY_STORAGE_KEY) || "[]");
    return new Set(
      Array.isArray(parsed)
        ? parsed.filter((id): id is string => typeof id === "string").slice(-DISMISSED_OVERLAY_CAP)
        : [],
    );
  } catch {
    return new Set<string>();
  }
}

function persistDismissedOverlayIds(ids: Set<string>) {
  try {
    window.sessionStorage.setItem(
      DISMISSED_OVERLAY_STORAGE_KEY,
      JSON.stringify(Array.from(ids).slice(-DISMISSED_OVERLAY_CAP)),
    );
  } catch {
    // Session storage is a convenience; the in-memory set remains authoritative.
  }
}

function computeOverlayCapacity(usableHeight: number): number {
  return Math.max(
    1,
    Math.floor(
      (usableHeight - OVERLAY_CONTENT_PADDING + OVERLAY_CARD_GAP) /
        (OVERLAY_CARD_HEIGHT + OVERLAY_CARD_GAP),
    ),
  );
}

function getFallbackOverlayCapacity(): number {
  if (typeof window === "undefined") return computeOverlayCapacity(900 - 96);
  const usableHeight = Math.max(180, (window.screen?.availHeight || window.innerHeight || 900) - 96);
  return computeOverlayCapacity(usableHeight);
}

function upsertOverlayEntry(
  entries: ShotHistoryEntry[],
  nextEntry: ShotHistoryEntry,
  dismissedIds: Set<string>,
  maxQueueSize: number,
) {
  if (dismissedIds.has(nextEntry.id)) return entries;
  const withoutCurrent = entries.filter((entry) => entry.id !== nextEntry.id);
  // Add new screenshot to the bottom, pushing older shots upwards into the FIFO queue
  const updated = [...withoutCurrent, nextEntry];
  return updated.slice(-Math.max(1, maxQueueSize));
}

export type OverlayPageProps = {
  onPreview?: (entryId: string) => void;
};

export default function OverlayPage({ onPreview }: OverlayPageProps = {}) {
  const { locale } = useUiPreferences();
  const text = overlayCopy[locale];
  const [entries, setEntries] = useState<ShotHistoryEntry[]>([]);
  const [settings, setSettings] = useState<ShotSettings>(DEFAULT_SHOT_SETTINGS);
  const [presentation, setPresentation] = useState<PresentationState>("hidden");
  const [manualPinned, setManualPinned] = useState(false);
  const [visibleCapacity, setVisibleCapacity] = useState<number>(getFallbackOverlayCapacity);
  const dismissedEntryIdsRef = useRef<Set<string>>(readDismissedOverlayIds());
  const entriesRef = useRef(entries);
  const settingsRef = useRef(settings);
  const presentationRef = useRef(presentation);
  const visibleCapacityRef = useRef(visibleCapacity);
  const isPointerInsideRef = useRef(false);
  const isDraggingRef = useRef(false);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    entriesRef.current = entries;
  }, [entries]);

  useEffect(() => {
    settingsRef.current = settings;
  }, [settings]);

  useEffect(() => {
    presentationRef.current = presentation;
  }, [presentation]);

  useEffect(() => {
    visibleCapacityRef.current = visibleCapacity;
  }, [visibleCapacity]);

  const applyOverlayMetrics = useCallback((result?: { visibleCapacity?: number } | null) => {
    if (result && typeof result.visibleCapacity === "number" && result.visibleCapacity > 0) {
      setVisibleCapacity(result.visibleCapacity);
    }
  }, []);

  const clearTimer = useCallback(() => {
    if (timerRef.current) clearTimeout(timerRef.current);
    timerRef.current = null;
  }, []);

  const collapsedState = useCallback(
    (): PresentationState => settings.overlayVisibilityMode === "shortcut-only" ? "hidden" : "collapsed",
    [settings.overlayVisibilityMode],
  );

  const scheduleAutoHide = useCallback(() => {
    clearTimer();
    if (
      isPointerInsideRef.current ||
      settings.overlayVisibilityMode === "always-visible" ||
      manualPinned ||
      isDraggingRef.current
    ) return;
    timerRef.current = setTimeout(() => {
      setPresentation(collapsedState());
      timerRef.current = null;
    }, AUTO_HIDE_DELAY_MS);
  }, [clearTimer, collapsedState, manualPinned, settings.overlayVisibilityMode]);

  const revealForCapture = useCallback((count = entriesRef.current.length) => {
    clearTimer();
    setManualPinned(false);
    setPresentation("expanded");
    if (count > 0) {
      void nativeRuntime
        .setOverlayPresentation(
          count,
          "expanded",
          settingsRef.current.overlayCorner,
          settingsRef.current.overlayDisplayId,
        )
        .then(applyOverlayMetrics)
        .catch(() => undefined);
    }
  }, [applyOverlayMetrics, clearTimer]);

  const dismissEntry = useCallback((id: string) => {
    const dismissedIds = dismissedEntryIdsRef.current;
    dismissedIds.add(id);
    persistDismissedOverlayIds(dismissedIds);
    setEntries((current) => current.filter((entry) => entry.id !== id));
  }, []);

  const reloadSettings = useCallback(() => {
    void loadDesktopSettings()
      .then((nextSettings) => {
        setSettings(nextSettings);
        void nativeRuntime
          .getOverlayMetrics(nextSettings.overlayDisplayId)
          .then(applyOverlayMetrics)
          .catch(() => undefined);
      })
      .catch(() => undefined);
  }, [applyOverlayMetrics]);

  useEffect(() => {
    document.documentElement.classList.add("overlay-window");
    document.body.classList.add("overlay-window");
    reloadSettings();

    const disposers: Array<() => void> = [];
    void nativeRuntime.onShotCaptured(({ kind, entry }) => {
      if (dismissedEntryIdsRef.current.has(entry.id)) return;
      const current = entriesRef.current;
      const maxQueueSize = Math.max(visibleCapacityRef.current, settingsRef.current.historyLimit || 100);
      const nextEntries =
        kind === "updated"
          ? current.some((item) => item.id === entry.id)
            ? current.map((item) => (item.id === entry.id ? entry : item))
            : current
          : upsertOverlayEntry(current, entry, dismissedEntryIdsRef.current, maxQueueSize);
      entriesRef.current = nextEntries;
      setEntries(nextEntries);
      revealForCapture(nextEntries.length);
    }).then((dispose) => disposers.push(dispose));
    void nativeRuntime.onResultOverlayOpened(() => {
      if (entriesRef.current.length > 0) revealForCapture(entriesRef.current.length);
    }).then((dispose) => disposers.push(dispose));
    void nativeRuntime.onResultOverlayToggleRequested(() => {
      clearTimer();
      const collapsed = settingsRef.current.overlayVisibilityMode === "shortcut-only" ? "hidden" : "collapsed";
      setPresentation((current) => {
        if (current === "expanded") {
          setManualPinned(false);
          return collapsed;
        }
        setManualPinned(true);
        return "expanded";
      });
    }).then((dispose) => disposers.push(dispose));
    void nativeRuntime.onOverlayMetricsChanged((metrics) => {
      const prevCapacity = visibleCapacityRef.current;
      applyOverlayMetrics(metrics);
      if (
        metrics.visibleCapacity > 0 &&
        metrics.visibleCapacity !== prevCapacity &&
        entriesRef.current.length > 0 &&
        presentationRef.current !== "hidden"
      ) {
        void nativeRuntime
          .setOverlayPresentation(
            entriesRef.current.length,
            presentationRef.current,
            settingsRef.current.overlayCorner,
            settingsRef.current.overlayDisplayId,
          )
          .catch(() => undefined);
      }
    }).then((dispose) => disposers.push(dispose));
    void nativeRuntime.onShotDeleted(({ id }) => {
      setEntries((current) => current.filter((entry) => entry.id !== id));
    }).then((dispose) => disposers.push(dispose));
    void nativeRuntime.onShotHistoryCleared(() => {
      setEntries([]);
    }).then((dispose) => disposers.push(dispose));
    void nativeRuntime.onDesktopSettingsChanged(reloadSettings).then((dispose) => disposers.push(dispose));

    return () => {
      clearTimer();
      document.documentElement.classList.remove("overlay-window");
      document.body.classList.remove("overlay-window");
      disposers.forEach((dispose) => dispose());
    };
  }, [applyOverlayMetrics, clearTimer, reloadSettings, revealForCapture]);

  useEffect(() => {
    if (isNativeRuntime()) return;
    const handleResize = () => {
      setVisibleCapacity(getFallbackOverlayCapacity());
    };
    window.addEventListener("resize", handleResize);
    return () => window.removeEventListener("resize", handleResize);
  }, []);

  useEffect(() => {
    const state = entries.length ? presentation : "hidden";
    if (state === "hidden") {
      void nativeRuntime
        .setOverlayPresentation(0, "hidden", settings.overlayCorner, settings.overlayDisplayId)
        .then(applyOverlayMetrics)
        .catch(() => undefined);
      return;
    }
    void nativeRuntime
      .setOverlayPresentation(entries.length, state, settings.overlayCorner, settings.overlayDisplayId)
      .then(applyOverlayMetrics)
      .catch(() => undefined);
  }, [applyOverlayMetrics, entries.length, presentation, settings.overlayCorner, settings.overlayDisplayId]);

  useEffect(() => {
    if (presentation === "expanded" && !manualPinned) scheduleAutoHide();
  }, [manualPinned, presentation, scheduleAutoHide, settings.overlayVisibilityMode]);

  useEffect(() => {
    const handleWindowBlur = () => {
      isPointerInsideRef.current = false;
      isDraggingRef.current = false;
      if (settings.overlayVisibilityMode !== "always-visible" && !manualPinned) {
        scheduleAutoHide();
      }
    };
    window.addEventListener("blur", handleWindowBlur);
    return () => window.removeEventListener("blur", handleWindowBlur);
  }, [manualPinned, scheduleAutoHide, settings.overlayVisibilityMode]);

  useEffect(() => {
    clearTimer();
    setManualPinned(false);
    setPresentation(settings.overlayVisibilityMode === "always-visible" ? "expanded" : collapsedState());
  }, [clearTimer, collapsedState, settings.overlayVisibilityMode]);

  const collapse = useCallback(() => {
    clearTimer();
    setManualPinned(false);
    setPresentation(collapsedState());
  }, [clearTimer, collapsedState]);

  const collapseForEditor = useCallback(() => {
    clearTimer();
    setManualPinned(false);
    const nextState = collapsedState();
    setPresentation(nextState);
    const count = entriesRef.current.length;
    void nativeRuntime
      .setOverlayPresentation(
        count,
        count > 0 ? nextState : "hidden",
        settingsRef.current.overlayCorner,
        settingsRef.current.overlayDisplayId,
      )
      .then(applyOverlayMetrics)
      .catch(() => undefined);
  }, [applyOverlayMetrics, clearTimer, collapsedState]);

  const previewEntry = useCallback((entryId: string) => {
    if (onPreview) {
      clearTimer();
      setManualPinned(false);
      onPreview(entryId);
      return;
    }
    collapseForEditor();
    void nativeRuntime.openEditorWindow(entryId, "preview").catch(() => undefined);
  }, [clearTimer, collapseForEditor, onPreview]);

  const editEntry = useCallback((entryId: string) => {
    collapseForEditor();
    void nativeRuntime.openEditorWindow(entryId).catch(() => undefined);
  }, [collapseForEditor]);

  const handleDragStateChange = useCallback((dragging: boolean) => {
    isDraggingRef.current = dragging;
  }, []);

  const handlePointerInteractionEnd = useCallback(() => {
    if (!isPointerInsideRef.current) {
      scheduleAutoHide();
    }
  }, [scheduleAutoHide]);

  if (presentation === "hidden") return null;

  if (presentation === "collapsed") {
    const isRightEdge = settings.overlayCorner.endsWith("right");
    const ChevronIcon = isRightEdge ? PanelLeftOpen : PanelRightOpen;
    return (
      <main
        className="fixed inset-0 flex h-full w-full items-center justify-center bg-transparent select-none"
        onMouseEnter={() => {
          isPointerInsideRef.current = true;
          clearTimer();
          setPresentation("expanded");
        }}
      >
        <button
          type="button"
          onClick={() => {
            clearTimer();
            setPresentation("expanded");
          }}
          aria-label={text.open}
          title={text.open}
          className="relative flex h-14 w-6 flex-col items-center justify-center gap-1 rounded-full border border-border/75 bg-popover/95 text-foreground shadow-md shadow-black/25 ring-1 ring-inset ring-white/10 transition-transform duration-150 hover:scale-105 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          <ChevronIcon className="h-3.5 w-3.5 text-muted-foreground" />
          {entries.length > 0 && (
            <span className="flex h-4 min-w-4 items-center justify-center rounded-full bg-primary px-1 text-[10px] font-semibold leading-none text-primary-foreground">
              {entries.length}
            </span>
          )}
        </button>
      </main>
    );
  }

  const visibleEntries = entries.slice(-visibleCapacity);
  const hiddenCount = Math.max(0, entries.length - visibleEntries.length);

  return (
    <main
      className="flex min-h-screen w-full items-end bg-transparent p-3"
      onMouseEnter={() => {
        isPointerInsideRef.current = true;
        clearTimer();
      }}
      onMouseLeave={() => {
        isPointerInsideRef.current = false;
        if (manualPinned || settings.overlayVisibilityMode === "always-visible" || isDraggingRef.current) return;
        clearTimer();
        timerRef.current = setTimeout(() => setPresentation(collapsedState()), POINTER_LEAVE_DELAY_MS);
      }}
      onMouseDown={(event) => {
        if (!(event.target as HTMLElement).closest("button,[data-shot-drag]")) {
          isDraggingRef.current = true;
          void nativeRuntime.startDragging().finally(() => {
            isDraggingRef.current = false;
            if (!isPointerInsideRef.current) scheduleAutoHide();
          });
        }
      }}
    >
      <div className="flex max-h-full w-full flex-col gap-3 justify-end overflow-visible">
        {visibleEntries.map((entry, index) => (
          <OverlayCard
            key={entry.id}
            entry={entry}
            text={text}
            queuedCount={index === 0 ? hiddenCount : 0}
            onCollapse={collapse}
            onDismiss={() => dismissEntry(entry.id)}
            onEdit={editEntry}
            onPreview={previewEntry}
            onDragStateChange={handleDragStateChange}
            onPointerInteractionEnd={handlePointerInteractionEnd}
          />
        ))}
      </div>
    </main>
  );
}

function OverlayCard({
  entry,
  text,
  queuedCount = 0,
  onCollapse,
  onDismiss,
  onEdit,
  onPreview,
  onDragStateChange,
  onPointerInteractionEnd,
}: {
  entry: ShotHistoryEntry;
  text: (typeof overlayCopy)["en"] | (typeof overlayCopy)["tr"];
  queuedCount?: number;
  onCollapse: () => void;
  onDismiss: () => void;
  onEdit: (entryId: string) => void;
  onPreview: (entryId: string) => void;
  onDragStateChange: (dragging: boolean) => void;
  onPointerInteractionEnd: () => void;
}) {
  const [previewUrl, setPreviewUrl] = useState("");
  const [nativeDragFailed, setNativeDragFailed] = useState(false);
  const pointerRef = useRef<{
    pointerId: number;
    startX: number;
    startY: number;
    dragging: boolean;
  } | null>(null);
  const suppressClickRef = useRef(false);
  const shotPath = entry.editedPath || entry.originalPath;
  const displayPath = formatPathForDisplay(shotPath);

  useEffect(() => {
    const clearPointer = () => {
      pointerRef.current = null;
    };
    window.addEventListener("blur", clearPointer);
    return () => window.removeEventListener("blur", clearPointer);
  }, []);

  useEffect(() => {
    let cancelled = false;
    setPreviewUrl("");
    void getShotImageDataUrl(shotPath, entry.editRevision, "high").then((url) => {
      if (!cancelled) setPreviewUrl(url);
    }).catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [shotPath, entry.editRevision]);

  const startNativeDrag = () => {
    if (!isNativeRuntime() || nativeDragFailed || !previewUrl) return;
    onDragStateChange(true);
    void nativeRuntime.startShotDrag(displayPath, previewUrl)
      .then((result) => {
        if (result === "Dropped") onDismiss();
      })
      .catch(() => setNativeDragFailed(true))
      .finally(() => {
        pointerRef.current = null;
        onDragStateChange(false);
        onPointerInteractionEnd();
      });
  };

  const onPointerDown = (event: PointerEvent<HTMLElement>) => {
    suppressClickRef.current = false;
    if (event.button !== 0 || isButtonTarget(event.target)) return;
    pointerRef.current = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      dragging: false,
    };
    if (isNativeRuntime() && !nativeDragFailed) {
      event.currentTarget.setPointerCapture(event.pointerId);
    }
  };

  const onPointerMove = (event: PointerEvent<HTMLElement>) => {
    const pointer = pointerRef.current;
    if (!pointer || pointer.pointerId !== event.pointerId || pointer.dragging) return;
    const movedX = event.clientX - pointer.startX;
    const movedY = event.clientY - pointer.startY;
    if (Math.hypot(movedX, movedY) < SHOT_DRAG_THRESHOLD_PX) return;
    if (isNativeRuntime() && !nativeDragFailed && !previewUrl) return;
    pointer.dragging = true;
    suppressClickRef.current = true;
    startNativeDrag();
  };

  const onPointerUp = (event: PointerEvent<HTMLElement>) => {
    const pointer = pointerRef.current;
    if (!pointer || pointer.pointerId !== event.pointerId) return;
    const wasDragging = pointer.dragging;
    pointerRef.current = null;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    if (!wasDragging) {
      onPointerInteractionEnd();
    }
  };

  const onPointerCancel = (event: PointerEvent<HTMLElement>) => {
    onPointerUp(event);
  };

  const onCardClick = (event: MouseEvent<HTMLElement>) => {
    if (isButtonTarget(event.target)) {
      suppressClickRef.current = false;
      return;
    }
    if (suppressClickRef.current) {
      suppressClickRef.current = false;
      return;
    }
    onPreview(entry.id);
  };

  const startFallbackDrag = (event: DragEvent<HTMLElement>) => {
    if (isButtonTarget(event.target)) {
      event.preventDefault();
      return;
    }
    const pointer = pointerRef.current;
    if (
      pointer &&
      Math.hypot(event.clientX - pointer.startX, event.clientY - pointer.startY) < SHOT_DRAG_THRESHOLD_PX
    ) {
      event.preventDefault();
      return;
    }
    if (isNativeRuntime() && !nativeDragFailed) {
      event.preventDefault();
      return;
    }
    suppressClickRef.current = true;
    event.dataTransfer.effectAllowed = "copy";
    event.dataTransfer.setData("text/plain", displayPath);
  };

  return (
    <article
      data-shot-drag
      draggable={!isNativeRuntime() || nativeDragFailed}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerCancel}
      onClick={onCardClick}
      onKeyDown={(event) => {
        if (isButtonTarget(event.target) || (event.key !== "Enter" && event.key !== " ")) return;
        event.preventDefault();
        onPreview(entry.id);
      }}
      onDragStart={startFallbackDrag}
      onDragEnd={(event) => {
        if (event.dataTransfer.dropEffect !== "none") onDismiss();
      }}
      role="button"
      tabIndex={0}
      aria-label={text.preview}
      className="group relative isolate h-[175px] w-[250px] shrink-0 cursor-copy overflow-hidden rounded-xl border border-border/75 bg-card/95 shadow-md shadow-black/25 ring-1 ring-inset ring-white/10 dark:ring-white/10 focus-within:ring-2 focus-within:ring-ring transition-transform duration-200 ease-out hover:scale-[1.01]"
      title={displayPath}
    >
      {previewUrl ? (
        <img
          src={previewUrl}
          alt={text.preview}
          className="block h-full w-full select-none object-cover object-center transition-transform duration-300 ease-out group-hover:scale-105"
          decoding="async"
          draggable={false}
        />
      ) : (
        <div className="grid h-full place-items-center bg-muted/90"><Image className="h-7 w-7 text-muted-foreground" /></div>
      )}
      {queuedCount > 0 && (
        <span
          aria-label={text.moreQueuedTitle(queuedCount)}
          title={text.moreQueuedTitle(queuedCount)}
          className="pointer-events-none absolute left-2 top-2 z-10 inline-flex items-center rounded-full border border-white/15 bg-black/70 px-2 py-0.5 text-[10px] font-semibold leading-none tabular-nums text-white shadow-sm"
        >
          {text.moreQueued(queuedCount)}
        </span>
      )}
      <div className="pointer-events-none absolute inset-x-0 bottom-0 h-16 bg-gradient-to-t from-black/75 via-black/35 to-transparent opacity-0 transition-opacity duration-200 group-hover:opacity-100 group-focus-within:opacity-100" />
      <div className="absolute inset-x-0 bottom-0 flex items-center justify-between gap-2 px-2.5 pb-2 pt-4 opacity-0 transition-opacity duration-200 group-hover:opacity-100 group-focus-within:opacity-100">
        <span className="pointer-events-none truncate rounded bg-black/55 px-1.5 py-0.5 text-[10px] font-medium tabular-nums text-white/90">
          {entry.width}×{entry.height}
        </span>
        <div className="flex gap-0.5 rounded-full border border-border/75 bg-popover/95 p-0.5 shadow-md ring-1 ring-inset ring-white/10">
          <Button size="icon" variant="ghost" className="h-7 w-7" aria-label={text.copyImage} title={text.copyImage} onClick={() => void nativeRuntime.copyShotImage(entry.id)}><Copy className="h-3.5 w-3.5" /></Button>
          <Button size="icon" variant="ghost" className="h-7 w-7" aria-label={text.edit} title={text.edit} onClick={() => onEdit(entry.id)}><Edit3 className="h-3.5 w-3.5" /></Button>
          <Button size="icon" variant="ghost" className="h-7 w-7" aria-label={text.collapse} title={text.collapse} onClick={onCollapse}><PanelLeftClose className="h-3.5 w-3.5" /></Button>
          <Button size="icon" variant="ghost" className="h-7 w-7" aria-label={text.dismiss} title={text.dismiss} onClick={onDismiss}><X className="h-3.5 w-3.5" /></Button>
        </div>
      </div>
    </article>
  );
}

function formatPathForDisplay(path: string) {
  if (path.startsWith("\\\\?\\UNC\\")) return `\\\\${path.slice("\\\\?\\UNC\\".length)}`;
  if (path.startsWith("\\\\?\\")) return path.slice("\\\\?\\".length);
  return path;
}

function isButtonTarget(target: EventTarget | null) {
  return target instanceof Element && target.closest("button") !== null;
}
