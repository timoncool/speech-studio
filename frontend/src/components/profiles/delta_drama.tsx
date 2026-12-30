import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "delta_drama", stages: ["tts"] },
  Renderer: function Renderer({ allowed, request, rules, onChange }: ProfileProps) {
    const { t, i18n } = useTranslation();
    const duration = rules.request.duration_sec;
    return <div className="grid min-w-0 gap-2 text-xs text-text">
      {duration?.type === "number" && <div>
        <label className="grid min-w-0 gap-1">
          {t("deltaDrama.duration")}
          <input type="number" lang={i18n.language} min={duration.minimum} max={duration.maximum} step="any"
            className="min-w-0 w-full rounded-md border border-border bg-surface px-2 py-1 focus-visible:outline-accent"
            disabled={!allowed} value={typeof request.duration_sec === "number" ? request.duration_sec : ""}
            onChange={({ currentTarget: input }) => {
              if (input.validity.valid) onChange("request", "duration_sec", input.value === "" ? undefined : input.valueAsNumber);
            }} />
        </label>
        <p className="text-muted">{t("deltaDrama.durationHint")}</p>
      </div>}
      {rules.request.postprocess_output?.type === "boolean" && <div className="flex items-start gap-1">
        <label className="flex min-w-0 items-start gap-2">
          <input type="checkbox" className="accent-accent focus-visible:outline-accent" disabled={!allowed}
            checked={request.postprocess_output === true}
            onChange={event => onChange("request", "postprocess_output", event.currentTarget.checked)} />
          {t("deltaDrama.postprocess")}
        </label>
        <Hint text={t("deltaDrama.postprocessHint")} />
      </div>}
    </div>;
  },
};
