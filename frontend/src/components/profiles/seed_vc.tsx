import { useTranslation } from "react-i18next";
import type { ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

// eslint-disable-next-line react-refresh/only-export-components -- ProfileSlot requires both exports.
export const identity = { slug: "seed_vc", stages: ["vc"] } as const;

export function Renderer({ stage, allowed, request, rules, onChange }: ProfileProps) {
  const { t } = useTranslation();
  if (stage !== "vc" || !rules.request.seed) {
    return <p role="status" className="text-warn">{t("conversion.unavailable")}</p>;
  }
  return <>
    <label className="block">{t("modelSettings.seed")}
      <input type="number" min={0} max={Number.MAX_SAFE_INTEGER} step={1} required disabled={!allowed}
        className="block w-full rounded-md border border-border bg-surface-2 px-2.5 py-1.5 focus:border-accent"
        value={typeof request.seed === "number" ? request.seed : ""}
        onChange={event => {
          const value = event.currentTarget.valueAsNumber;
          onChange("request", "seed", Number.isSafeInteger(value) && value >= 0 ? value : undefined);
        }} />
    </label>
    <p className="text-muted">{t("seedVC.speech")} <Hint text={t("seedVC.compare")} /></p>
  </>;
}
