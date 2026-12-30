import { useEffect, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { api, ApiError, type TransferReveal } from "../../lib/api";
import type { Trial } from "./transferDraft";

type Props = {
  trials: Trial[];
  primary: string;
  secondary: string;
  renderPlayer: (id: string, label: string) => ReactNode;
  onApply: (id: string) => void;
  onCancel: () => void;
};

type Side = { trial: Trial; label: string };

function PairDetails({ first, second, secondary }: { first: Side; second: Side; secondary: string }) {
  const { t, i18n } = useTranslation();
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<TransferReveal | "gone" | "failed" | null>(null);
  const left = first.trial;
  const right = second.trial;
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    void api.voiceTransferReveal([left.id, right.id], signal).then(answer => {
      if (signal.aborted) return;
      if (answer.modes[0] !== left.recipe?.mode || answer.modes[1] !== right.recipe?.mode) {
        setResult("failed");
      } else {
        setResult(answer);
      }
    }, error => {
      if (!signal.aborted) setResult(error instanceof ApiError && error.code === "transfer_gone" ? "gone" : "failed");
    });
    return () => controller.abort();
  }, [left.id, right.id, left.recipe?.mode, right.recipe?.mode, attempt]);

  return <section aria-live="polite" className="space-y-1">
    <h4>{first.label} · {second.label}</h4>
    {result === null ? <p>{t("trialReveal.loading")}</p>
      : typeof result === "string" ? <>
        <p role="alert">{t(result === "gone" ? "trialReveal.gone" : "trialReveal.failed")}</p>
        <button type="button" className={secondary} onClick={() => {
          setResult(null);
          setAttempt(value => value + 1);
        }}>{t("trialReveal.retry")}</button>
      </> : <>
        <p>{t(result.comparable ? "trialReveal.comparable" : "trialReveal.different")}</p>
        {[first, second].map(({ trial, label }) => {
          const recipe = trial.recipe!;
          const score = result.wespeaker?.find(item => item.id === trial.id)?.score;
          return <p key={trial.id}>
            {label} · {recipe.engine} · {t(recipe.mode === "timbre" ? "clipCompare.timbre" : "clipCompare.refText")}
            {recipe.seed != null && <> · {t("trialReveal.seed", { value: recipe.seed.toLocaleString(i18n.language) })}</>}
            {recipe.engine === "qwen3-tts-ru" && <> · {t(recipe.automatic_stress ? "trialReveal.auto" : "trialReveal.manual")}</>}
            {" · "}{score == null ? t("trialReveal.unavailable")
              : t("trialReveal.score", { value: score.toLocaleString(i18n.language, { maximumFractionDigits: 4 }) })}
          </p>;
        })}
      </>}
  </section>;
}

export default function TrialComparison(props: Props) {
  const session = props.trials.map(({ id, recipe }) => [
    id, recipe?.generation, recipe?.engine, recipe?.mode, recipe?.seed, recipe?.automatic_stress,
  ]);
  return <ComparisonSession key={JSON.stringify(session)} {...props} />;
}

function ComparisonSession({ trials, primary, secondary, renderPlayer, onApply, onCancel }: Props) {
  const { t, i18n } = useTranslation();
  const [order] = useState(() => {
    const ids = trials.map(item => item.id);
    for (let i = ids.length - 1; i > 0; i--) {
      const j = Math.floor(Math.random() * (i + 1));
      [ids[i], ids[j]] = [ids[j], ids[i]];
    }
    return ids;
  });
  const [choice, setChoice] = useState<string | null>(null);
  const [revealed, setRevealed] = useState(false);
  const sides = order.map((id, index) => ({
    trial: trials.find(item => item.id === id)!,
    label: t("clipCompare.side", { n: (index + 1).toLocaleString(i18n.language) }),
  }));
  const selected = sides.findIndex(side => side.trial.id === choice);
  const pairs = revealed && sides[selected]?.trial.recipe
    ? sides.flatMap((side, index) => {
      if (index === selected || !side.trial.recipe) return [];
      const first = sides[Math.min(selected, index)];
      const second = sides[Math.max(selected, index)];
      return [<PairDetails key={JSON.stringify([first.trial.id, second.trial.id])}
        first={first} second={second} secondary={secondary} />];
    }) : [];
  return (
    <fieldset className="space-y-3 text-[12px]">
      <legend>{t("trialComparison.choose")}</legend>
      {sides.map(({ trial: { id }, label: side }, index) => {
        const number = trials.findIndex(item => item.id === id) + 1;
        const label = revealed
          ? `${side} · ${t("voices.transferPreview")} ${number.toLocaleString(i18n.language)}`
          : side;
        return <div key={id} className="space-y-1">
          <label className="flex items-center gap-2">
            <input type="radio" name="trial-comparison" autoFocus={index === 0}
              checked={choice === id} onChange={() => setChoice(id)} />
            {label}
          </label>
          {renderPlayer(id, label)}
        </div>;
      })}
      {pairs.length > 0 && <p>{t("trialReveal.limits")}</p>}
      {pairs}
      <div className="flex flex-wrap gap-2">
        {revealed
          ? <button type="button" className={primary} disabled={!choice}
              onClick={() => choice && onApply(choice)}>{t("trialComparison.apply")}</button>
          : <button type="button" className={primary} disabled={!choice}
              onClick={() => setRevealed(true)}>{t("clipCompare.reveal")}</button>}
        <button type="button" className={secondary} onClick={onCancel}>{t("trialComparison.cancel")}</button>
      </div>
    </fieldset>
  );
}
