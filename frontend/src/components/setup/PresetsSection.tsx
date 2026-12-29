import { useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, SELECTION_CHANGED, usePresetInventory, type HardwarePresets } from "../../lib/api";
import { SETTINGS_CHANGED, useChanged } from "../../lib/mcpBridge";

export function MediaWarning({ hardware }: { hardware: HardwarePresets["hardware"] }) {
  const { t } = useTranslation();
  return hardware.ffmpeg_available === true ? null : (
    <p role="alert" className="text-[12px] text-[var(--color-warn)]">{t("appleSetup.media")}</p>
  );
}

export default function PresetsSection({ onApplied }: { onApplied?: () => void }) {
  const { t } = useTranslation();
  const selectId = useId();
  const { data, load, loading, error, mac } = usePresetInventory();
  const [busy, setBusy] = useState(false);
  const [applyError, setApplyError] = useState<string | null>(null);
  // «custom» writes nothing, so the settings still hold the preset they were on
  const [custom, setCustom] = useState(false);
  const applying = useRef(false);
  useChanged(SETTINGS_CHANGED, load);
  useChanged(SELECTION_CHANGED, () => { if (!applying.current) void load(); });
  const hw = data?.hardware;
  const cur = custom ? "custom" : data?.current ?? "";
  const presets = data?.presets.map((p) => {
    const a = p.availability;
    const disabled = mac && p.id !== "custom" && (hw?.ffmpeg_available !== true || a?.state !== "ready");
    const title = mac && /cuda|nvidia/i.test(p.title) ? p.id : p.title;
    return { ...p, disabled, title: !disabled && p.id === hw?.recommended ? `${title} ★` : title };
  });
  const curP = presets?.find((p) => p.id === cur);
  const apply = async (id: string) => {
    if (busy || loading || error || !presets?.some((p) => p.id === id && !p.disabled)) return;
    applying.current = true;
    setBusy(true);
    setApplyError(null);
    try {
      const response = await api.applyPreset(id);
      applying.current = false;
      if (!response.ok || response.id !== id) throw new Error(t("appleSetup.mismatch"));
      setCustom(id === "custom");
      const next = await load();
      if (!next) return;
      if (mac && id !== "custom" && next.current !== id) throw new Error(t("appleSetup.mismatch"));
      onApplied?.();
    } catch (e) {
      setApplyError(String(e));
    } finally {
      applying.current = false;
      setBusy(false);
    }
  };
  return (
    <div className="min-w-0 mb-4 pb-3 border-b border-[var(--color-border)] wrap-anywhere">
      <label htmlFor={selectId} className="block text-[11px] uppercase tracking-[0.16em] text-[var(--color-muted)] mb-1.5">{t("hwPreset.title")}</label>
      <div className="@container px-2.5 py-2 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)]">
        <div className="flex flex-col gap-2.5 @[420px]:flex-row @[420px]:items-center">
          <div className="min-w-0 @[420px]:flex-1">
            <div className="flex items-center gap-2.5 text-[12px] font-medium">
              <span className="w-1.5 h-1.5 rounded-full shrink-0 bg-[var(--color-accent)]" />
              <span className="min-w-0">{mac ? t("appleSetup.hardware") : hw ? (hw.hasGpu ? t("hwPreset.gpu", { name: hw.gpuName, gb: hw.totalVramGb.toFixed(0) }) : t("hwPreset.noGpu")) : "…"}</span>
            </div>
            <div className="mono mt-1 text-[10px] @[420px]:pl-4">
              {curP && <span className="block text-[11px] font-medium @[420px]:inline @[420px]:mr-1.5">{curP.title}</span>}
              <span className="text-[var(--color-muted)]">{mac && curP && /cuda|nvidia/i.test(curP.subtitle) ? null : curP?.subtitle ?? t("hwPreset.ram", { gb: hw?.totalRamGb.toFixed(0) ?? "?" })}</span>
            </div>
          </div>
          <select id={selectId} value={cur} onChange={(e) => void apply(e.target.value)} disabled={busy || loading || !!error}
            className="min-w-0 w-full max-w-full min-h-10 @[420px]:w-auto @[420px]:max-w-[45%] @[420px]:min-h-8 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[11px] mono focus-visible:outline-2 focus-visible:outline-[var(--color-accent)] disabled:opacity-50">
            {!curP && <option disabled value={cur}>{t("appleSetup.unknown")}</option>}
            {presets?.map((p) => <option key={p.id} disabled={p.disabled} value={p.id}>{p.title}</option>)}
          </select>
        </div>
        {mac && hw && <>
          <MediaWarning hardware={hw} />
          {!hw.ready_tts?.length && <p role="status">{t("appleSetup.tts")}</p>}
          {presets?.filter((p) => p.disabled).map(({ id, title, availability: a }) => (
            <p key={id} className="text-[12px] text-[var(--color-muted)]">
              {title}: {a?.state === "unavailable" ? t("appleSetup.unavailable") : a?.state === "ready" ? t("appleSetup.media") : t("appleSetup.unknown")}
              {!a?.tts && <> {t("appleSetup.tts")}</>}
              {!a?.llm && <> {t("appleSetup.llm")}</>}
              {a?.reason && !/cuda|nvidia/i.test(a.reason) && <> {a.reason}</>}
            </p>
          ))}
        </>}
        {(error || applyError) && <p role="alert">{error || applyError}</p>}
        {(mac || error || applyError) && <button disabled={loading || busy} onClick={() => { setApplyError(null); void load(); }} className="text-xs underline">{t("url.retry")}</button>}
      </div>
    </div>
  );
}
