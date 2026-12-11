import { useTranslation } from "react-i18next";
import type { VoiceEntry } from "../../lib/api";
import { groupReferences, referenceLanguage, referenceLanguageName, voiceLabel } from "../../lib/voices";
import Hint, { Tip } from "../Hint";

export type BlockVoiceVariants = {
  baseName: string;
  base?: VoiceEntry;
  inherited: string | null;
  list: VoiceEntry[];
};

export default function VoiceVariants({ choices, voice, language, hasOwnReference, needsTranscript, onSelect }: {
  choices: BlockVoiceVariants;
  voice: string | null;
  language: string;
  hasOwnReference: boolean;
  needsTranscript: boolean;
  onSelect: (voice: string | null) => void;
}) {
  const { t, i18n } = useTranslation();
  const { matching, other } = groupReferences(choices.list, language);
  const selectedOther = other.find(v => v.name === voice);
  const alternate = other.filter(v => v.name !== voice);
  const target = language && referenceLanguageName(language, i18n.language);
  const current = voice === choices.baseName ? choices.base : selectedOther;
  const currentLanguage = referenceLanguage(current?.card.lang);
  const button = (name: string, label: string, entry?: VoiceEntry) => {
    const code = referenceLanguage(entry?.card.lang);
    const source = code ? referenceLanguageName(code, i18n.language) : t("speech.referenceLanguageUnknown");
    const missingText = needsTranscript && !!entry && !entry.transcript?.trim();
    const hint = hasOwnReference ? t("hint.voiceVariantOwnReference") : missingText ? t("hint.voiceVariantNeedsText")
      : t("hint.voiceVariantSelect", { language: source });
    const selected = voice === name;
    return <Tip key={name} text={hint}>
      <button type="button" aria-pressed={selected} disabled={hasOwnReference || missingText}
        onClick={() => onSelect(name === choices.inherited ? null : name)}
        className={`px-2 py-0.5 rounded-md border disabled:opacity-50 ${selected ? "border-[var(--color-accent)] text-[var(--color-text)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
        {label}{code && <span className="ml-1 opacity-70">· {code.toUpperCase()}</span>}
      </button>
    </Tip>;
  };
  const variant = (v: VoiceEntry) => button(v.name, v.card.variant || voiceLabel(v), v);
  return <div role="group" aria-label={t("speech.voiceVariant")} className="col-span-full space-y-1 text-[11px]">
    <div className="flex flex-wrap items-center gap-1">
      <span className="mr-1 text-[var(--color-muted)]">{t("speech.voiceVariant")} <Hint text={t("hint.voiceVariant")} /></span>
      {button(choices.baseName, t("speech.variantBase"), choices.base)}
      {matching.map(variant)}
      {selectedOther && variant(selectedOther)}
    </div>
    {hasOwnReference ? <p className="text-[var(--color-muted)]">{t("hint.voiceVariantOwnReference")}</p> : <>
      {target && currentLanguage && currentLanguage !== language && <p className="text-[var(--color-warn)]">
        {t("speech.referenceLanguageMismatch", { source: referenceLanguageName(currentLanguage, i18n.language), target })}
      </p>}
      {!target && <p className="text-[var(--color-muted)]">{t("speech.referenceLanguageAuto")}</p>}
      {target && !matching.length && referenceLanguage(choices.base?.card.lang) !== language &&
        <p className="text-[var(--color-muted)]">{t("speech.referenceLanguageNoMatch", { language: target })}</p>}
      {alternate.length > 0 && <details key={language}>
        <summary className="w-fit cursor-pointer text-[var(--color-muted)]" title={t("hint.voiceVariantAlternates")}>{t("speech.referenceAlternates")}</summary>
        <div className="mt-1 flex flex-wrap gap-1">{alternate.map(variant)}</div>
      </details>}
    </>}
  </div>;
}
