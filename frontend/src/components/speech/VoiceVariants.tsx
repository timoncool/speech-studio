import { useRef } from "react";
import { useTranslation } from "react-i18next";
import Hint from "../Hint";

export type VariantChoices = {
  base: string;
  inherited: string | null;
  list: { name: string; variant: string }[];
};

export default function VoiceVariants({ variants, active, onChange }: {
  variants: VariantChoices;
  active: string | null;
  onChange: (voice: string | null) => void;
}) {
  const { t } = useTranslation();
  const buttons = useRef<(HTMLButtonElement | null)[]>([]);
  const choices = [{ name: variants.base, variant: t("speech.variantBase") }, ...variants.list];
  const selected = choices.findIndex((choice) => choice.name === active);
  const choose = (name: string) => onChange(name === variants.inherited ? null : name);
  return (
    <div role="radiogroup" aria-label={t("speech.voiceVariant")} className="col-span-full flex flex-wrap items-center gap-1 text-[11px]">
      <span className="text-[var(--color-muted)] mr-1">{t("speech.voiceVariant")} <Hint text={t("hint.voiceVariant")} /></span>
      {choices.map(({ name, variant }, index) => (
        <button key={name} type="button" role="radio" aria-checked={selected === index}
          ref={(button) => { buttons.current[index] = button; }}
          tabIndex={index === Math.max(0, selected) ? 0 : -1}
          onClick={() => choose(name)}
          onKeyDown={(event) => {
            let next: number;
            switch (event.key) {
              case "ArrowLeft": case "ArrowUp": next = (index + choices.length - 1) % choices.length; break;
              case "ArrowRight": case "ArrowDown": next = (index + 1) % choices.length; break;
              case "Home": next = 0; break;
              case "End": next = choices.length - 1; break;
              default: return;
            }
            event.preventDefault();
            event.stopPropagation();
            buttons.current[next]?.focus();
            choose(choices[next].name);
          }}
          className={`px-2 py-0.5 rounded-md border focus-visible:outline-2 focus-visible:outline-[var(--color-accent)] ${selected === index ? "border-[var(--color-accent)] text-[var(--color-text)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
          {variant}
        </button>
      ))}
    </div>
  );
}
