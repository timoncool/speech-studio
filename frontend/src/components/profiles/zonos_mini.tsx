import { useTranslation } from "react-i18next";
import { validValue, type ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

// eslint-disable-next-line react-refresh/only-export-components -- ProfileSlot requires both exports.
export const identity = { slug: "zonos_mini", stages: ["tts"] } as const;

const embedding = 663150624 + 452325440 + 45385728;
const extra = 4034646368 + 1548700000;

export function Renderer({ stage, rules, request, onChange, allowed }: ProfileProps) {
  const { t, i18n } = useTranslation();
  const bytes = new Intl.NumberFormat(i18n.language).format;
  const rule = rules.request.seed;
  if (stage !== "tts" || rule?.type !== "integer" || rule.minimum !== 0 || rule.maximum !== 4294967295
    || rule.enum !== undefined || (request.seed !== undefined && !validValue(rule, request.seed))) {
    return <p role="status" className="text-warn">{t("modelSpeech.unsupported")}</p>;
  }
  return <div className="grid min-w-0 gap-1 text-xs wrap-anywhere">
    <p>{t("zonosMini.embedding", { size: bytes(embedding) })} <Hint text={t("zonosMini.estimate")} /></p>
    <p>{t("zonosMini.reference", { size: bytes(embedding + extra), extra: bytes(extra) })}</p>
    <p className="text-muted">{t("zonosMini.language")}</p>
    <label className="grid min-w-0 gap-1">{t("modelSettings.seed")}
      <input className="w-full min-w-0 rounded-md border border-border bg-surface px-2 py-1 focus-visible:outline-accent"
        type="number" min={rule.minimum} max={rule.maximum} step={1} disabled={!allowed}
        value={request.seed === undefined ? "" : String(request.seed)} placeholder={t("setup.default")}
        onChange={event => {
          const input = event.currentTarget;
          if (input.validity.badInput) return;
          if (!input.value) onChange("request", "seed", undefined);
          else if (validValue(rule, input.valueAsNumber)) onChange("request", "seed", input.valueAsNumber);
        }} />
    </label>
  </div>;
}
