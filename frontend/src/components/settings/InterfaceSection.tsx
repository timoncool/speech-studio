import { useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AudioLines, Footprints, Languages, Music, Rocket, Scaling, SunMoon, Volume2 } from "lucide-react";
import { livePlaybackEnabled, setLivePlaybackEnabled } from "../../lib/livePlayback";
import { voiceGateApi } from "../../lib/voiceGate";
import { setSimpleMode, useSimpleMode } from "../../lib/simpleMode";
import { DUB_LANGS, LANGS, setLang, type Lang } from "../../lib/i18n";
import { playSfx, setSfxEnabled, sfxEnabled } from "../../lib/sfx";
import SettingSwitch from "./SettingSwitch";
import ActingModeSetting from "./ActingModeSetting";
import ShortcutsSection from "./ShortcutsSection";
import { THEMES, savedTheme, setTheme, type Theme } from "../../lib/theme";
import { masterVolume, setMasterVolume, MASTER_VOLUME_EVENT } from "../../lib/masterVolume";
import { setUiScale, storedUiScale, UI_SCALE_EVENT, UI_SCALE_MAX, UI_SCALE_MIN, UI_SCALE_STEP } from "../../lib/uiScale";

const langName = (code: Lang) => DUB_LANGS.find((l) => l.code === code)?.name ?? code;
const settingRow = "grid grid-cols-[auto_minmax(0,1fr)] @[420px]:grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 gap-y-2 px-3 py-2.5";
const selectField = "col-span-full @[420px]:col-span-1 min-w-0 max-w-full bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";
const rangeField = "col-span-full @[420px]:col-span-1 min-w-0 @[420px]:w-44 flex items-center gap-3";

export default function InterfaceSection() {
  const { t, i18n } = useTranslation();
  const [sfx, setSfx] = useState(sfxEnabled());
  const [live, setLive] = useState(livePlaybackEnabled());
  const [theme, setThemeState] = useState<Theme>(savedTheme());
  const [volume, setVolume] = useState(Math.round(masterVolume() * 100));
  const [scale, setScale] = useState(storedUiScale);
  const appliedScale = useRef(scale);
  const scaleDrag = useRef<{ pointerId: number; draft: number | null } | null>(null);
  const [autostart, setAutostart] = useState(false);
  const simple = useSimpleMode();
  const selectId = useId();
  const themeId = useId();
  const volumeId = useId();
  const scaleId = useId();
  useEffect(() => {
    voiceGateApi.get().then((g) => setAutostart(g.autostart), () => undefined);
  }, []);
  const toggleAutostart = () => {
    const v = !autostart;
    setAutostart(v);
    voiceGateApi.set({ autostart: v }).then((g) => setAutostart(g.autostart), () => setAutostart(!v));
  };
  useEffect(() => {
    const onScale = (e: Event) => {
      appliedScale.current = (e as CustomEvent<number>).detail;
      // Keep the pointer until release: further native input events have no pointer ID.
      if (scaleDrag.current) scaleDrag.current.draft = null;
      setScale(appliedScale.current);
    };
    const cancelScale = () => {
      if (!scaleDrag.current) return;
      scaleDrag.current = null;
      setScale(appliedScale.current);
    };
    const finishScale = (event: PointerEvent) => {
      const drag = scaleDrag.current;
      if (!drag || drag.pointerId !== event.pointerId) return;
      if (event.type !== "pointerup") {
        cancelScale();
        return;
      }
      scaleDrag.current = null;
      if (drag.draft !== null && drag.draft !== appliedScale.current) setUiScale(drag.draft);
    };
    const onVolume = (e: Event) => setVolume(Math.round((e as CustomEvent<number>).detail * 100));
    window.addEventListener(UI_SCALE_EVENT, onScale);
    window.addEventListener("pointerup", finishScale, true);
    window.addEventListener("pointercancel", finishScale, true);
    window.addEventListener("lostpointercapture", finishScale, true);
    window.addEventListener("blur", cancelScale);
    window.addEventListener(MASTER_VOLUME_EVENT, onVolume);
    return () => {
      window.removeEventListener(UI_SCALE_EVENT, onScale);
      window.removeEventListener("pointerup", finishScale, true);
      window.removeEventListener("pointercancel", finishScale, true);
      window.removeEventListener("lostpointercapture", finishScale, true);
      window.removeEventListener("blur", cancelScale);
      window.removeEventListener(MASTER_VOLUME_EVENT, onVolume);
    };
  }, []);
  return (
    <div className="@container min-w-0 space-y-3 wrap-anywhere">
    <div className="max-w-2xl rounded-lg border border-[var(--color-border)] divide-y divide-[var(--color-border)] bg-[var(--color-surface-2)]/40">
      <div className={settingRow}>
        <Languages size={15} className="shrink-0 text-[var(--color-accent-2)]" />
        <label htmlFor={selectId} className="min-w-0">
          <span className="block text-[13px] font-medium">{t("prefs.uiLanguage")}</span>
          <span className="block text-[11px] leading-snug text-[var(--color-muted)]">{t("prefs.uiLanguageHint")}</span>
        </label>
        <select id={selectId} value={i18n.language as Lang} onChange={(e) => setLang(e.target.value as Lang)} className={selectField}>
          {LANGS.map((l) => <option key={l} value={l}>{langName(l)}</option>)}
        </select>
      </div>
      <div className={settingRow}>
        <SunMoon size={15} className="shrink-0 text-[var(--color-accent-2)]" />
        <label htmlFor={themeId} className="min-w-0">
          <span className="block text-[13px] font-medium">{t("prefs.theme")}</span>
          <span className="block text-[11px] leading-snug text-[var(--color-muted)]">{t("prefs.themeHint")}</span>
        </label>
        <select id={themeId} value={theme} onChange={(e) => { const v = e.target.value as Theme; setThemeState(v); setTheme(v); }}
          className={selectField}>
          {THEMES.map((v) => <option key={v} value={v}>{t(`prefs.theme_${v}`)}</option>)}
        </select>
      </div>
      <div className={settingRow}>
        <Scaling size={15} className="shrink-0 text-[var(--color-accent-2)]" />
        <label htmlFor={scaleId} className="min-w-0">
          <span className="block text-[13px] font-medium">{t("prefs.uiScale")}</span>
          <span className="block text-[11px] leading-snug text-[var(--color-muted)]">{t("prefs.uiScaleHint")}</span>
        </label>
        <div className={rangeField}>
          <input id={scaleId} type="range" min={UI_SCALE_MIN} max={UI_SCALE_MAX} step={UI_SCALE_STEP} value={scale}
            onPointerDown={(e) => {
              if (e.button !== 0 || scaleDrag.current) return;
              scaleDrag.current = { pointerId: e.pointerId, draft: appliedScale.current };
            }}
            onChange={(e) => {
              const next = Number(e.target.value);
              const drag = scaleDrag.current;
              if (!drag) {
                if (next !== appliedScale.current) setUiScale(next);
              } else if (drag.draft !== null) {
                drag.draft = next;
                setScale(next);
              }
            }}
            className="min-w-0 flex-1 accent-[var(--color-accent)]" />
          <span className="w-9 shrink-0 whitespace-nowrap text-right mono text-[11px] tabular-nums text-[var(--color-muted)]">{scale}%</span>
        </div>
      </div>
      <div className={settingRow}>
        <Volume2 size={15} className="shrink-0 text-[var(--color-accent-2)]" />
        <label htmlFor={volumeId} className="min-w-0">
          <span className="block text-[13px] font-medium">{t("prefs.volume")}</span>
          <span className="block text-[11px] leading-snug text-[var(--color-muted)]">{t("prefs.volumeHint")}</span>
        </label>
        <div className={rangeField}>
          <input id={volumeId} type="range" min={0} max={100} step={1} value={volume}
            onChange={(e) => { const v = Number(e.target.value); setVolume(v); setMasterVolume(v / 100); }}
            className="min-w-0 flex-1 accent-[var(--color-accent)]" />
          <span className="w-9 shrink-0 whitespace-nowrap text-right mono text-[11px] tabular-nums text-[var(--color-muted)]">{volume}%</span>
        </div>
      </div>
      <SettingSwitch icon={Music} label={t("settings.sounds")} hint={t("prefs.soundsHint")} on={sfx}
        onToggle={() => { const v = !sfx; setSfx(v); setSfxEnabled(v); if (v) playSfx("notify"); }} />
      <SettingSwitch icon={AudioLines} label={t("prefs.livePlayback")} hint={t("prefs.livePlaybackHint")} on={live}
        onToggle={() => { const v = !live; setLive(v); setLivePlaybackEnabled(v); }} />
      <SettingSwitch icon={Rocket} label={t("voiceGate.autostart")} hint={t("voiceGate.autostartHint")} on={autostart} onToggle={toggleAutostart} />
      <SettingSwitch icon={Footprints} label={t("simple.title")} hint={t("simple.hint")} on={simple} onToggle={() => setSimpleMode(!simple)} />
    </div>
    <ActingModeSetting />
    <ShortcutsSection />
    </div>
  );
}
