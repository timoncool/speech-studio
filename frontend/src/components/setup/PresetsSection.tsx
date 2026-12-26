import { useEffect, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, SELECTION_CHANGED } from "../../lib/api";
import { SETTINGS_CHANGED, useChanged } from "../../lib/mcpBridge";

// Пресет под железо: автоопределение GPU/VRAM -> рекомендованные кванты, но юзер применяет любой сам.
// Облачный пресет включает OpenRouter на все стадии — работает даже на слабом ПК без своей GPU.
export default function PresetsSection({ onApplied }: { onApplied?: () => void }) {
  const { t } = useTranslation();
  const selectId = useId();
  const [data, setData] = useState<Awaited<ReturnType<typeof api.hwPresets>> | null>(null);
  const [busy, setBusy] = useState(false);
  // «custom» writes nothing, so the settings still hold the preset they were on
  const [custom, setCustom] = useState(false);
  const load = () => { api.hwPresets().then(setData).catch(() => {}); };
  useEffect(() => { load(); }, []);
  useChanged(SETTINGS_CHANGED, load);
  useChanged(SELECTION_CHANGED, load);
  const apply = async (id: string) => {
    setBusy(true);
    setCustom(id === "custom");
    try { await api.applyPreset(id); onApplied?.(); } catch { /* ignore */ }
    setBusy(false);
  };
  const hw = data?.hardware;
  const cur = custom ? "custom" : data?.current ?? "";
  const presets = data?.presets.map((p) => ({ ...p, title: p.id === hw?.recommended ? `${p.title} ★` : p.title }));
  const curP = presets?.find((p) => p.id === cur);
  return (
    <div className="min-w-0 mb-4 pb-3 border-b border-[var(--color-border)] wrap-anywhere">
      <label htmlFor={selectId} className="block text-[11px] uppercase tracking-[0.16em] text-[var(--color-muted)] mb-1.5">{t("hwPreset.title")}</label>
      <div className="@container px-2.5 py-2 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)]">
        <div className="flex flex-col gap-2.5 @[420px]:flex-row @[420px]:items-center">
          <div className="min-w-0 @[420px]:flex-1">
            <div className="flex items-center gap-2.5 text-[12px] font-medium">
              <span className="w-1.5 h-1.5 rounded-full shrink-0 bg-[var(--color-accent)]" />
              <span className="min-w-0">{hw ? (hw.hasGpu ? t("hwPreset.gpu", { name: hw.gpuName, gb: hw.totalVramGb.toFixed(0) }) : t("hwPreset.noGpu")) : "…"}</span>
            </div>
            <div className="mono mt-1 text-[10px] @[420px]:pl-4">
              {curP && <span className="block text-[11px] font-medium @[420px]:inline @[420px]:mr-1.5">{curP.title}</span>}
              <span className="text-[var(--color-muted)]">{curP?.subtitle ?? t("hwPreset.ram", { gb: hw?.totalRamGb.toFixed(0) ?? "?" })}</span>
            </div>
          </div>
          <select id={selectId} value={cur} onChange={(e) => apply(e.target.value)} disabled={busy}
            className="min-w-0 w-full max-w-full min-h-10 @[420px]:w-auto @[420px]:max-w-[45%] @[420px]:min-h-8 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[11px] mono focus-visible:outline-2 focus-visible:outline-[var(--color-accent)] disabled:opacity-50">
            {presets?.map((p) => <option key={p.id} value={p.id}>{p.title}</option>)}
          </select>
        </div>
      </div>
    </div>
  );
}
