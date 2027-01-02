import { useCompactHeader, setCompactHeader } from "../../lib/compactHeader";
import { useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { PanelTop, Footprints, Languages, Scaling, SunMoon } from "lucide-react";
import { setSimpleMode, useSimpleMode } from "../../lib/simpleMode";
import { interfaceLanguageName, LANGS, setLang, type Lang } from "../../lib/i18n";
import SkinEditor from "./SkinEditor";
import SettingSwitch from "./SettingSwitch";
import { THEMES, savedTheme, setTheme, type Theme } from "../../lib/theme";
import { setUiScale, storedUiScale, UI_SCALE_EVENT, UI_SCALE_MAX, UI_SCALE_MIN, UI_SCALE_STEP } from "../../lib/uiScale";

import { settingRow, selectField, rangeField } from "./settingFields";

export default function InterfaceSection() {
  const { t, i18n } = useTranslation();
  const [theme, setThemeState] = useState<Theme>(savedTheme());
  const [scale, setScale] = useState(storedUiScale);
  const appliedScale = useRef(scale);
  const scaleDrag = useRef<{ pointerId: number; draft: number | null } | null>(null);
  const compact = useCompactHeader();
  const simple = useSimpleMode();
  const selectId = useId();
  const themeId = useId();
  const scaleId = useId();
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
    window.addEventListener(UI_SCALE_EVENT, onScale);
    window.addEventListener("pointerup", finishScale, true);
    window.addEventListener("pointercancel", finishScale, true);
    window.addEventListener("lostpointercapture", finishScale, true);
    window.addEventListener("blur", cancelScale);
    return () => {
      window.removeEventListener(UI_SCALE_EVENT, onScale);
      window.removeEventListener("pointerup", finishScale, true);
      window.removeEventListener("pointercancel", finishScale, true);
      window.removeEventListener("lostpointercapture", finishScale, true);
      window.removeEventListener("blur", cancelScale);
    };
  }, []);
  return (
    <div className="@container min-w-0 space-y-4 wrap-anywhere">
    <div className="max-w-2xl rounded-lg border border-[var(--color-border)] divide-y divide-[var(--color-border)] bg-[var(--color-surface-2)]/40">
      <div className={settingRow} data-settings-part="language">
        <Languages size={15} className="shrink-0 text-[var(--color-accent-2)]" />
        <label htmlFor={selectId} className="min-w-0">
          <span className="block text-[13px] font-medium">{t("prefs.uiLanguage")}</span>
          <span className="block text-[11px] leading-snug text-[var(--color-muted)]">{t("prefs.uiLanguageHint")}</span>
        </label>
        <select id={selectId} value={i18n.language as Lang} onChange={(e) => setLang(e.target.value as Lang)} className={selectField}>
          {LANGS.map((l) => <option key={l} value={l} lang={l}>{interfaceLanguageName(l)}</option>)}
        </select>
      </div>
      <div className={settingRow} data-settings-part="theme">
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
      <div className={settingRow} data-settings-part="scale">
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
      <SettingSwitch icon={PanelTop} label={t("skin.compact")} hint={t("skin.compactHint")} on={compact} onToggle={()=>setCompactHeader(!compact)} />
      <SettingSwitch icon={Footprints} label={t("simple.title")} hint={t("simple.hint")} on={simple} onToggle={() => setSimpleMode(!simple)} />
    </div>
    <SkinEditor />
    </div>
  );
}
