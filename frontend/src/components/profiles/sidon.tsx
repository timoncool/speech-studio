import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "sidon", stages: ["ops"] },
  Renderer: function Renderer({ request, onChange, allowed, stage, session }: ProfileProps) {
    const { t } = useTranslation();
    if (stage !== "ops" || Object.keys(session).length) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    const duration = Number(request.audio_chunk_duration_sec ?? 30);
    const overlap = Number(request.audio_chunk_overlap_sec ?? 5);
    const invalid = Math.fround(overlap) >= Math.fround(duration);
    return <>
      <span className="inline-flex items-center gap-1 text-muted">
        {t("idea11.title")}<Hint text={t("sidon.hint")} />
      </span>
      {(["audio_chunk_duration_sec", "audio_chunk_overlap_sec"] as const).map(key => {
        const window = key === "audio_chunk_duration_sec";
        return <label key={key} className="grid min-w-0 gap-1 text-sm">
          {window ? t("sidon.duration") : t("sidon.overlap")}
          <input type="number" step="any" min={window ? 0.02 : 0} max={120}
            className="min-w-0 w-full rounded-md border border-border bg-surface px-2 py-1 focus-visible:outline-accent"
            disabled={!allowed} aria-invalid={invalid} value={window ? duration : overlap}
            onChange={event => onChange("request", key, event.target.value === "" ? undefined : event.target.valueAsNumber)} />
        </label>;
      })}
      {invalid && <p role="alert" className="text-warn">{t("sidon.invalid")}</p>}
    </>;
  },
};
