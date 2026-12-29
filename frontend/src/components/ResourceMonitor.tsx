import { useLayoutEffect, useRef, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { createPortal } from "react-dom";
import { Move, PictureInPicture2, Minimize2 } from "lucide-react";
import { assignmentText, deviceLabel, useMonitor, validBytes } from "../lib/deviceStatus";
import { openDeviceTargets } from "../lib/deviceTargets";
import { fmtBytes } from "../lib/format";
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
  const { t, i18n } = useTranslation();
  const hw = useMonitor();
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

  if (!hw) return null;
  const lang = i18n.language;
  const kinds = hw.devices?.map(device => device.kind);
  const running = hw.assignments?.filter(row => row.running !== undefined);
  const unknown = t("queue84.unknown");
  const active = kinds && running && running.length > 0
    ? running.length === 1 ? deviceLabel(kinds, running[0].running!, t, lang)
      : t("deviceStatus.active", { number: running.length.toLocaleString(lang) })
    : unknown;
  const ramPct = validBytes(hw.usedRam, hw.totalRam) ? hw.usedRam / hw.totalRam * 100 : null;
  const lead = ramPct ?? 0;
  const bytes = (value: number | null, total: number | null) =>
    validBytes(value, total) ? fmtBytes(value) : unknown;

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
        <span className="mono text-[11px] tabular-nums">{active}</span>
        {ramPct !== null && <span className="mono text-[10px] text-muted tabular-nums hidden lg:inline">
          {t("deviceTargets.ram")} {Math.round(ramPct).toLocaleString(lang)}%
        </span>}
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
          <span className="text-[12px] font-semibold truncate flex-1">{t("monitor.title")}</span>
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
          <p className="text-xs font-medium">{t("up08.running")}: {active}</p>
          {kinds && hw.assignments?.map((row, index) => (
            <div key={row.route || index} className="text-[11px] space-y-1">
              <p>{row.model} {t(`deviceStatus.tasks.${row.task}` as const)}</p>
              <p className="text-muted">{assignmentText(row, kinds, t, lang)}</p>
              {row.route && <button type="button" onClick={() => openDeviceTargets(row.route!)}
                className="rounded border border-border px-2 py-1 text-accent-2 focus-visible:outline-2 focus-visible:outline-accent">
                {t("deviceTargets.title")}
              </button>}
            </div>
          ))}
          {kinds && hw.devices?.map((device, index) => {
            const { memory, totalBytes: total, usedBytes: used, freeBytes: free } = device;
            const label = memory === "system" ? t("deviceTargets.ram") : memory === "shared"
              ? t("deviceStatus.shared") : memory === "dedicated" ? t("deviceTargets.vram") : unknown;
            return <div key={index} className="border-t border-border pt-2 text-[11px] space-y-1">
              <p className="font-medium">{deviceLabel(kinds, index, t, lang)} · {label}</p>
              {memory === "shared" && device.kind === "gpu" ? <p>{t("deviceTargets.ram")}</p> : <>
                {total && validBytes(used, total)
                  ? <Bar label={t("deviceStatus.used")} pct={used / total * 100} right={fmtBytes(used)} />
                  : <p>{t("deviceStatus.used")}: {unknown}</p>}
                <p>{t("deviceStatus.total")}: {bytes(total, total)}</p>
                <p>{t("deviceStatus.free")}: {bytes(free, total)}</p>
                <p className="text-muted">{t("monitor.process")}: {bytes(device.processBytes, total)}</p>
              </>}
            </div>;
          })}
          {!kinds && <>
            {ramPct !== null && <Bar label="RAM" pct={ramPct}
              right={fmtBytes(hw.usedRam) + " / " + fmtBytes(hw.totalRam)} />}
            <p className="text-[11px]">{t("monitor.process")}: {hw.processRam > 0 ? bytes(hw.processRam, hw.totalRam) : unknown}</p>
            {validBytes(hw.usedVram, hw.totalVram) && <Bar label="VRAM"
              pct={hw.usedVram / hw.totalVram * 100} right={fmtBytes(hw.usedVram) + " / " + fmtBytes(hw.totalVram)} />}
          </>}
          {hw.gpuName && <div className="border-t border-border pt-2 text-[11px] space-y-1">
            <p>{t("deviceStatus.sensor")}</p>
            {Number.isFinite(hw.gpuUtilization) && hw.gpuUtilization > 0 && hw.gpuUtilization <= 100 &&
              <Bar label="GPU" pct={hw.gpuUtilization} right={t("deviceStatus.load") + ": " + hw.gpuUtilization.toLocaleString(lang) + "%"} />}
            {Number.isFinite(hw.temperature) && hw.temperature > 0 && <p>{hw.temperature.toLocaleString(lang)}°</p>}
            {Number.isFinite(hw.powerLimit) && hw.powerLimit > 0 && Number.isFinite(hw.powerDraw) && hw.powerDraw > 0 &&
              <p>{t("monitor.power")}: {Math.round(hw.powerDraw).toLocaleString(lang)} / {Math.round(hw.powerLimit).toLocaleString(lang)} {t("units.watt")}</p>}
          </div>}
        </div>
      </div>
    </div>
  );
}
