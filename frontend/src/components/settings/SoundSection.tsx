import { useEffect, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { AudioLines, Music, Volume2 } from "lucide-react";
import SettingSwitch from "./SettingSwitch";
import { settingRow, rangeField } from "./settingFields";
import { livePlaybackEnabled, setLivePlaybackEnabled } from "../../lib/livePlayback";
import { playSfx, setSfxEnabled, sfxEnabled } from "../../lib/sfx";
import ActingModeSetting from "./ActingModeSetting";
import { masterVolume, setMasterVolume, MASTER_VOLUME_EVENT } from "../../lib/masterVolume";

export default function SoundSection() {
  const { t } = useTranslation();
  const [sfx, setSfx] = useState(sfxEnabled());
  const [live, setLive] = useState(livePlaybackEnabled());
  const [volume, setVolume] = useState(Math.round(masterVolume() * 100));
  const volumeId = useId();
  useEffect(() => {
    const onVolume = (e: Event) => setVolume(Math.round((e as CustomEvent<number>).detail * 100));
    window.addEventListener(MASTER_VOLUME_EVENT, onVolume);
    return () => window.removeEventListener(MASTER_VOLUME_EVENT, onVolume);
  }, []);

  return (
    <div className="@container min-w-0 space-y-4 wrap-anywhere">
    <div className="max-w-2xl rounded-lg border border-[var(--color-border)] divide-y divide-[var(--color-border)] bg-[var(--color-surface-2)]/40">
      <div className={settingRow} data-settings-part="volume">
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
    </div>
    <ActingModeSetting />
    </div>
  );
}
