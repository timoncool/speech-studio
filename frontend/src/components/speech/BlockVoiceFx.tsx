import { useTranslation } from "react-i18next";
import { VOICE_FX } from "../../lib/speech";
import Hint from "../Hint";

export default function BlockVoiceFx({ value, onChange }: { value?: string | null; onChange: (value: string) => void }) {
  const { t } = useTranslation();
  return (
    <label className="text-[11px] text-[var(--color-muted)]">{t("speech.voiceFx")} <Hint text={t("hint.voiceFx")} />
      <select value={value ?? ""} onChange={(e) => onChange(e.target.value)} aria-label={t("speech.voiceFx")}
        className="mt-1 w-full bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]">
        <option value="">{t("speech.voiceFxAsSpeaker")}</option>
        <option value="none">{t("speech.voiceFx_none")}</option>
        {VOICE_FX.map((f) => <option key={f} value={f}>{t(`speech.voiceFx_${f}`)}</option>)}
      </select>
    </label>
  );
}
