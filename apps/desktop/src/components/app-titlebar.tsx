"use client";

import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";
import { AtrisShotMark } from "@/components/brand/atris-shot-mark";
import { isNativeRuntime } from "@/lib/native-runtime";
import { useUiPreferences } from "@/lib/ui-preferences";
import { cn } from "@/lib/utils";

export type AppTitlebarProps = {
  title: string;
  subtitle?: string;
  badge?: string;
  leftSlot?: React.ReactNode;
  centerSlot?: React.ReactNode;
  rightSlot?: React.ReactNode;
  className?: string;
};

const chromeLabels = {
  en: {
    minimize: "Minimize",
    maximize: "Maximize",
    restore: "Restore",
    close: "Close",
  },
  tr: {
    minimize: "Küçült",
    maximize: "Ekranı kapla",
    restore: "Önceki boyut",
    close: "Kapat",
  },
} as const;

export function AppTitlebar({
  title,
  subtitle,
  badge,
  leftSlot,
  centerSlot,
  rightSlot,
  className,
}: AppTitlebarProps) {
  const { locale } = useUiPreferences();
  const [maximized, setMaximized] = useState(false);
  const labels = chromeLabels[locale];

  useEffect(() => {
    if (!isNativeRuntime()) return;
    let active = true;
    let unlisten: (() => void) | undefined;
    const currentWindow = getCurrentWindow();

    const syncMaximized = () => {
      void currentWindow
        .isMaximized()
        .then((value) => {
          if (active) setMaximized(value);
        })
        .catch(() => undefined);
    };

    syncMaximized();
    void currentWindow
      .onResized(() => {
        syncMaximized();
      })
      .then((fn) => {
        if (active) {
          unlisten = fn;
        } else {
          fn();
        }
      })
      .catch(() => undefined);

    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  const handleMinimize = () => {
    if (!isNativeRuntime()) return;
    void getCurrentWindow().minimize().catch(() => undefined);
  };

  const handleToggleMaximize = () => {
    if (!isNativeRuntime()) return;
    void getCurrentWindow().toggleMaximize().catch(() => undefined);
  };

  const handleClose = () => {
    if (!isNativeRuntime()) return;
    void getCurrentWindow().close().catch(() => undefined);
  };

  return (
    <header
      className={cn(
        "flex h-9 shrink-0 select-none items-center border-b border-border/70 bg-background/95 text-foreground",
        className,
      )}
    >
      <div
        className="flex h-full min-w-0 items-center gap-2 pl-3 pr-2"
        data-tauri-drag-region="deep"
      >
        {leftSlot ? (
          <div
            className="flex shrink-0 items-center gap-1.5"
            data-tauri-drag-region="false"
            onDoubleClick={(event) => event.stopPropagation()}
          >
            {leftSlot}
          </div>
        ) : null}
        <AtrisShotMark className="h-4 w-4 rounded-[4px]" title={title} />
        <span className="truncate text-xs font-semibold">{title}</span>
        {subtitle ? (
          <span className="hidden truncate text-[11px] text-muted-foreground sm:inline">
            {subtitle}
          </span>
        ) : null}
        {badge ? (
          <span className="shrink-0 rounded border border-border/70 bg-muted/70 px-1.5 py-0.5 text-[10px] font-medium leading-none text-muted-foreground">
            {badge}
          </span>
        ) : null}
      </div>

      <div
        className="flex h-full min-w-0 flex-1 items-center justify-center px-2"
        data-tauri-drag-region="deep"
      >
        {centerSlot ? (
          <div
            className="flex min-w-0 items-center gap-2"
            data-tauri-drag-region="false"
            onDoubleClick={(event) => event.stopPropagation()}
          >
            {centerSlot}
          </div>
        ) : null}
      </div>

      <div className="flex h-full shrink-0 items-center" data-tauri-drag-region="false">
        {rightSlot ? <div className="mr-1 flex items-center gap-1">{rightSlot}</div> : null}
        <button
          type="button"
          className="inline-flex h-9 w-11 items-center justify-center text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
          aria-label={labels.minimize}
          title={labels.minimize}
          onClick={handleMinimize}
        >
          <Minus className="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          className="inline-flex h-9 w-11 items-center justify-center text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
          aria-label={maximized ? labels.restore : labels.maximize}
          title={maximized ? labels.restore : labels.maximize}
          onClick={handleToggleMaximize}
        >
          {maximized ? <Copy className="h-3 w-3" /> : <Square className="h-3 w-3" />}
        </button>
        <button
          type="button"
          className="inline-flex h-9 w-11 items-center justify-center text-muted-foreground transition-colors hover:bg-destructive hover:text-destructive-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
          aria-label={labels.close}
          title={labels.close}
          onClick={handleClose}
        >
          <X className="h-3.5 w-3.5" />
        </button>
      </div>
    </header>
  );
}
