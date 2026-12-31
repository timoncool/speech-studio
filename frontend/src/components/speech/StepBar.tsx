import { useId } from "react";
import { useTranslation } from "react-i18next";
import { Check } from "lucide-react";

export type Step = { id: "text" | "voices" | "voice" | "export"; done: boolean; run: () => void };

export default function StepBar({ steps }: { steps: Step[] }) {
  const { t, i18n } = useTranslation();
  const hint = useId();
  const next = steps.find((s) => !s.done);
  return (
    <nav aria-label={t("simple.steps")} className="flex flex-wrap items-center gap-x-1 gap-y-2 px-3 md:px-5 py-2 border-b border-[var(--color-border)]">
      <ol className="flex flex-wrap items-center gap-1">
        {steps.map((s, k) => {
          const current = s === next;
          return (
            <li key={s.id} className="flex items-center gap-1">
              {k > 0 && <span aria-hidden className="w-4 h-px bg-[var(--color-border)]" />}
              <button type="button" onClick={s.run} aria-current={current ? "step" : undefined}
                aria-describedby={current ? hint : undefined}
                className={`inline-flex min-h-8 items-center gap-1.5 pl-1 pr-2.5 py-1 rounded-full border text-[12px] focus-visible:outline-2 focus-visible:outline-[var(--color-accent)] hover:bg-[var(--color-surface-2)] ${current ? "border-[var(--color-accent)] text-[var(--color-text)]" : "border-transparent text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
                <span aria-hidden="true" className={`grid place-items-center w-5 h-5 rounded-full text-[11px] font-semibold tabnum ${s.done ? "bg-[var(--color-accent)]/20 text-[var(--color-accent)]" : current ? "bg-[var(--color-accent)] text-[var(--color-on-accent)]" : "bg-[var(--color-surface-2)]"}`}>
                  {s.done ? <Check size={12} /> : (k + 1).toLocaleString(i18n.language)}
                </span>
                {t(`simple.step_${s.id}`)}
                {s.done && <span className="sr-only">{t("prefs.done")}</span>}
              </button>
            </li>
          );
        })}
      </ol>
      <p id={hint} role="status" className="basis-full md:basis-auto md:ml-3 text-[12px] text-[var(--color-muted)]">
        {next ? t(`simple.next_${next.id}`) : t("simple.allDone")}
      </p>
    </nav>
  );
}
