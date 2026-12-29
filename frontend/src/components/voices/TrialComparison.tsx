import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { Trial } from "./transferDraft";

type Props = {
  trials: Trial[];
  primary: string;
  secondary: string;
  renderPlayer: (id: string, label: string) => ReactNode;
  onApply: (id: string) => void;
  onCancel: () => void;
};

export default function TrialComparison({ trials, primary, secondary, renderPlayer, onApply, onCancel }: Props) {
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
  return (
    <fieldset className="space-y-3 text-[12px]">
      <legend>{t("trialComparison.choose")}</legend>
      {order.map((id, index) => {
        const side = t("clipCompare.side", { n: (index + 1).toLocaleString(i18n.language) });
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
