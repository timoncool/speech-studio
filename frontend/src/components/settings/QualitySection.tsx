import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { MemoryStick, Timer } from "lucide-react";
import { api } from "../../lib/api";
import SettingSwitch from "./SettingSwitch";
import DiagnosticsPanel from "./DiagnosticsPanel";
import { SETTINGS_CHANGED, useChanged } from "../../lib/mcpBridge";
import Hint from "../Hint";

// Тумблеры — слоты active.json. defaultOn: слот, которого ещё нет в файле, считается включённым.
const DIAGNOSTICS = [
  { key: "bench", icon: Timer, labelKey: "settings.bench", hintKey: "settings.benchHint", tipKey: "settings.benchHint", defaultOn: false },
] as const;

type Row = (typeof DIAGNOSTICS)[number];
const IDLE_MINUTES = ["0", "5", "15", "30", "60"] as const;

type Selection = Record<string, unknown>;
const automatic = { tts_idle_unload_min: "15", tts_keep_loaded: "0" };

const isOn = (sel: Selection, row: Row) => (row.defaultOn ? sel[row.key] !== "0" : sel[row.key] === "1");

export default function QualitySection() {
  const { t, i18n } = useTranslation();
  const [manual, setManual] = useState<typeof automatic | null>(null);
  const [sel, setSel] = useState<Selection | null>(null);
  const [saving, setSaving] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reread, setReread] = useState(0);
  useChanged(SETTINGS_CHANGED, () => setReread((n) => n + 1));

  useEffect(() => {
    let current = true;
    api.capabilities()
      .then((c) => { if (current) setSel(c.selection ?? {}); })
      .catch((e: unknown) => { if (current) setError(t("prefs.loadFailed", { error: e instanceof Error ? e.message : String(e) })); });
    return () => { current = false; };
  }, [t, reread]);

  const idle = String(sel?.tts_idle_unload_min ?? automatic.tts_idle_unload_min);
  const keep = String(sel?.tts_keep_loaded ?? automatic.tts_keep_loaded);
  const auto = idle === automatic.tts_idle_unload_min && keep === automatic.tts_keep_loaded;
  const duration = (minutes: string) => minutes === "0" ? t("prefs.idleNever")
    : t("prefs.idleMinutes", { n: Number(minutes).toLocaleString(i18n.language) });

  const save = async (changes: Record<string, string>) => {
    if (!sel || saving) return;
    setError(null);
    try {
      for (const [key, value] of Object.entries(changes)) {
        if (value === sel[key] || (key === "tts_idle_unload_min" && value === idle) || (key === "tts_keep_loaded" && value === keep)) continue;
        setSaving(key);
        setSel(await api.setSelection(key, value));
      }
    } catch (e) {
      setError(t("prefs.saveFailed", { error: e instanceof Error ? e.message : String(e) }));
    } finally {
      setSaving(null);
    }
  };

  const group = (title: string, rows: readonly Row[]) => (
    <section className="mb-5">
      <h4 className="text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)] mb-2">{title}</h4>
      <div className="rounded-lg border border-[var(--color-border)] divide-y divide-[var(--color-border)] bg-[var(--color-surface-2)]/40">
        {rows.map((row) => (
          <SettingSwitch key={row.key} icon={row.icon} label={t(row.labelKey)} hint={t(row.hintKey)} tip={t(row.tipKey)}
            on={sel ? isOn(sel, row) : row.defaultOn} busy={saving === row.key} disabled={!sel || saving !== null}
            onToggle={() => { if (sel) void save({ [row.key]: isOn(sel, row) ? "0" : "1" }); }} />
        ))}
      </div>
    </section>
  );

  return (
    <div className="max-w-2xl">
      {error && <p role="alert" className="mb-3 mono text-[11px] text-[var(--color-warn)] break-words">{error}</p>}
      <section className="mb-5">
        <h4 className="text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)] mb-2">{t("prefs.vram")}</h4>
        <div className="flex flex-wrap items-center gap-2 mb-2 text-[12px]">
          <span role="status" className="flex-1 min-w-40">
            {sel ? <strong className="block font-semibold">{t(auto ? "uxresources.auto" : "uxresources.manual")}</strong> : !error && t("uxresources.loading")}
            {sel && <>{t("prefs.idleUnload")}: {duration(idle)}{keep === "1" && <> · {t("prefs.keepTts")}</>}</>}
            {sel && (keep === "1" || idle === "0") && <span className="block mt-1">{t("r34prefs.retention")}</span>}
          </span>
          {sel && (!auto || manual) && (
            <button type="button" disabled={saving !== null} className="rounded-md border border-[var(--color-border)] px-2 py-1 disabled:opacity-50"
              onClick={() => {
                if (auto && manual) void save(manual);
                else {
                  if (!manual || !error) setManual({ tts_idle_unload_min: idle, tts_keep_loaded: keep });
                  void save(automatic);
                }
              }}>
              {t(auto ? "uxresources.restore" : "uxresources.useAuto")}
            </button>
          )}
        </div>
        <details>
          <summary className="cursor-pointer text-[12px] mb-2">{t("uxresources.manual")}</summary>
        <div className="flex flex-wrap items-center gap-3 px-3 py-2.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)]/40">
          <MemoryStick size={15} className="shrink-0 text-[var(--color-accent-2)]" />
          <label htmlFor="tts-idle" className="min-w-0 flex-1">
            <span className="block text-[13px] font-medium">{t("prefs.idleUnload")} <Hint text={t("prefs.idleUnloadHint")} /></span>
          </label>
          <select id="tts-idle" value={idle} disabled={!sel || saving !== null}
            onChange={(e) => void save({ tts_idle_unload_min: e.target.value })}
            className="shrink-0 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none">
            {IDLE_MINUTES.map((m) => <option key={m} value={m}>{duration(m)}</option>)}
          </select>
        </div>
        <div className="mt-2 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)]/40">
          <SettingSwitch icon={MemoryStick} label={t("prefs.keepTts")} hint={t("prefs.keepTtsHint")} tip={t("prefs.keepTtsHint")}
            on={keep === "1"} busy={saving === "tts_keep_loaded"} disabled={!sel || saving !== null}
            onToggle={() => void save({ tts_keep_loaded: keep === "1" ? "0" : "1" })} />
        </div>
        </details>
      </section>
      {group(t("prefs.diagnostics"), DIAGNOSTICS)}
      <DiagnosticsPanel />
    </div>
  );
}
