import { useTranslation } from "react-i18next";
import type { ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

// eslint-disable-next-line react-refresh/only-export-components -- ProfileSlot requires both exports.
export const identity = { slug: "meanvc2", stages: ["vc"] } as const;

export function Renderer({ stage, rules, request, allowed, onChange }: ProfileProps) {
  const { t } = useTranslation();
  const rule = rules.request.seed;
  if (stage !== "vc" || rule?.type !== "integer" || rule.minimum !== 0
    || rule.maximum !== Number.MAX_SAFE_INTEGER || rule.enum !== undefined) {
    return <p role="status" className="text-warn">{t("conversion.unavailable")}</p>;
  }
  return <div className="min-w-0 space-y-1">
    <label className="block">{t("modelSettings.seed")}
      <input type="number" min={rule.minimum} max={rule.maximum} step={1} required disabled={!allowed}
        className="block w-full min-w-0 rounded border border-border bg-surface-2 px-2 py-1 focus-visible:outline-accent"
        value={typeof request.seed === "number" ? request.seed : ""}
        onChange={event => {
          const value = event.currentTarget.valueAsNumber;
          onChange("request", "seed", Number.isSafeInteger(value) && value >= 0 ? value : undefined);
        }} />
    </label>
    <Hint text={t("meanVC2.seedHint")} />
  </div>;
}
