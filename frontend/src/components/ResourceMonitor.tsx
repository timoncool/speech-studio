import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { createPortal } from "react-dom";
import { Move, PictureInPicture2, Minimize2 } from "lucide-react";
import { api, type HwSnapshot } from "../lib/api";
import { named } from "../lib/a11y";
import { pageZoom } from "../lib/uiScale";
import { useFloatable, dockSlot } from "../lib/useFloatable";

function watchDock(notify: () => void) {
  const observer = new MutationObserver(notify);
  observer.observe(document.body, { childList: true, subtree: true, attributeFilter: ["id"] });
  return () => observer.disconnect();
}

function moreTrigger(slot: HTMLElement) {
  const group = slot.closest('[role="group"]');
  return group?.closest("header")?.querySelector<HTMLButtonElement>(`button[aria-controls="${group.id}"]`);
}

const PANEL_WIDTH = 248;
const gb = (n: number) => n / 1024 ** 3;

function heat(pct: number): string {
  if (pct >= 90) return "var(--color-danger, #ef4444)";
  if (pct >= 70) return "var(--color-warn, #f59e0b)";
  return "var(--color-accent, #22d3ee)";
}

/// Светящаяся точка-индикатор (цвет по нагрузке). Общий элемент чипа и шапки float-панели.
function Dot({ pct }: { pct: number }) {
  const c = heat(pct);
  return <span className="w-1.5 h-1.5 rounded-full" style={{ background: c, boxShadow: `0 0 8px ${c}` }} />;
}

function Bar({ label, pct, right }: { label: string; pct: number; right: string }) {
  const p = Math.max(0, Math.min(100, pct));
  const c = heat(p);
  return (
    <div>
      <div className="flex items-baseline justify-between text-[11px] mb-1">
        <span className="text-[var(--color-muted)]">{label}</span>
        <span className="mono tabular-nums text-[var(--color-text)]">{right}</span>
      </div>
      <div className="h-1.5 rounded-full bg-[var(--color-surface-2)] overflow-hidden">
        <div className="h-full rounded-full transition-[width] duration-500 ease-out"
          style={{ width: `${p}%`, background: c, boxShadow: `0 0 8px ${c}` }} />
      </div>
    </div>
  );
}

export default function ResourceMonitor() {
  const { t } = useTranslation();
  const unitGb = t("units.gb");
  const fmtGb = (n: number) => `${gb(n).toFixed(1)} ${unitGb}`;
  const [hw, setHw] = useState<HwSnapshot | null>(null);
  const [ok, setOk] = useState(true);
  const { floating, pos, panelRef, pop, dock, dragging, onDragStart } = useFloatable("monitor", {
    x: window.innerWidth / pageZoom() - PANEL_WIDTH - 20, y: 64,
  });
  const slot = useSyncExternalStore(watchDock, dockSlot);
  const action = useRef<"pop" | "dock" | null>(null);
  const chip = useRef<HTMLButtonElement>(null);
  const dockButton = useRef<HTMLButtonElement>(null);

  useLayoutEffect(() => {
    if (action.current === "pop") {
      action.current = null;
      dockButton.current?.focus({ preventScroll: true });
    } else if (action.current === "dock" && slot) {
      if (floating) {
        if (document.activeElement !== dockButton.current) action.current = null;
        dock();
      } else {
        action.current = null;
        const target = slot.closest("[inert]") ? moreTrigger(slot) : chip.current;
        target?.focus();
      }
    }
  });

  useEffect(() => {
    let alive = true;
    const poll = async () => {
      try { const s = await api.hwSnapshot(); if (alive) { setHw(s); setOk(true); } }
      catch { if (alive) setOk(false); }
    };
    poll();
    const timer = window.setInterval(poll, 1000);
    return () => { alive = false; window.clearInterval(timer); };
  }, []);

  if (!ok || !hw || (!hw.gpuName && hw.totalRam === 0)) return null;

  const vramPct = hw.totalVram ? (hw.usedVram / hw.totalVram) * 100 : 0;
  const ramPct = hw.totalRam ? (hw.usedRam / hw.totalRam) * 100 : 0;
  const powerPct = hw.powerLimit ? (hw.powerDraw / hw.powerLimit) * 100 : 0;
  const hasGpu = !!hw.gpuName;
  const lead = hasGpu ? hw.gpuUtilization : ramPct;

  // компактный чип в шапке (докнутый режим)
  if (!floating) {
    if (!slot) return null;
    return createPortal(
      <button ref={chip} type="button" {...named(t("monitor.popOut"))} onClick={() => {
        // A portal click bubbles through ResourceMonitor, not through the compact menu.
        const trigger = moreTrigger(slot);
        if (trigger?.getAttribute("aria-expanded") === "true") trigger.click();
        action.current = "pop";
        pop();
      }}
        className="inline-flex shrink-0 whitespace-nowrap items-center gap-2 px-2.5 h-8 rounded-md bg-[var(--color-surface-2)] border border-[var(--color-border)] hover:border-[var(--color-accent)] transition-colors focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]">
        <Dot pct={lead} />
        {hasGpu && <span className="mono text-[11px] tabular-nums">{Math.round(hw.gpuUtilization)}%</span>}
        <span className="mono text-[10px] text-[var(--color-muted)] tabular-nums hidden lg:inline">{hasGpu ? `${fmtGb(hw.usedVram)}/${fmtGb(hw.totalVram)}` : `RAM ${Math.round(ramPct)}%`}</span>
        <PictureInPicture2 size={13} className="text-[var(--color-muted)]" />
      </button>,
      slot,
    );
  }

  // оторванная драг-панель
  return (
    <div ref={panelRef} className="fixed z-50 select-none flex flex-col rounded-xl glass-panel"
      style={{ left: pos.x, top: pos.y, width: PANEL_WIDTH }}>
      <div className="flex shrink-0 items-center gap-1 pr-1 border-b border-[var(--color-border)]">
        <div onPointerDown={onDragStart}
          className={`flex flex-1 min-w-0 items-center gap-2 pl-3 h-11 touch-none ${dragging ? "cursor-grabbing" : "cursor-grab"}`}>
          <Move size={12} className="text-[var(--color-muted)]" />
          <Dot pct={lead} />
          <span className="text-[12px] font-semibold truncate flex-1">{hasGpu ? hw.gpuName.replace(/NVIDIA GeForce /i, "") : t("monitor.title")}</span>
          {hasGpu && <span className="mono truncate max-w-1/3 text-[11px] text-[var(--color-muted)]">{Math.round(hw.temperature)}°</span>}
        </div>
        <button ref={dockButton} type="button" {...named(t("float.dock"))} onClick={() => {
          action.current = "dock";
          if (dockSlot()) dock();
        }} className="grid place-items-center size-9 shrink-0 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]">
          <Minimize2 size={16} />
        </button>
      </div>
      <div className="min-h-0 overflow-y-auto overscroll-contain wrap-anywhere">
        <div className="px-3 pb-3 pt-2 space-y-2.5">
          {hasGpu && (
            <>
              <Bar label="GPU" pct={hw.gpuUtilization} right={`${Math.round(hw.gpuUtilization)}%`} />
              <Bar label="VRAM" pct={vramPct} right={`${fmtGb(hw.usedVram)} / ${fmtGb(hw.totalVram)}`} />
              <div className="flex items-center justify-between text-[11px]">
                <span className="text-[var(--color-muted)]">{t("monitor.power")}</span>
                <span className="mono tabular-nums">{Math.round(hw.powerDraw)} / {Math.round(hw.powerLimit)} {t("units.watt")}</span>
              </div>
              <div className="h-1 rounded-full bg-[var(--color-surface-2)] overflow-hidden">
                <div className="h-full rounded-full transition-[width] duration-500" style={{ width: `${Math.min(100, powerPct)}%`, background: heat(powerPct) }} />
              </div>
            </>
          )}
          <Bar label="RAM" pct={ramPct} right={`${fmtGb(hw.usedRam)} / ${fmtGb(hw.totalRam)}`} />
          <div className="flex items-center justify-between text-[10px] text-[var(--color-muted)]">
            <span>{t("monitor.process")}</span><span className="mono tabular-nums">{fmtGb(hw.processRam)}</span>
          </div>
        </div>
      </div>
    </div>
  );
}
