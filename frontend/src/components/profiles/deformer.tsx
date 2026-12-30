import { useTranslation } from "react-i18next";
import type { ProfileModule } from "../../lib/modelRoutes";
import Hint from "../Hint";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "deformer", stages: ["ops"] },
  Renderer({ request, rules, onChange }) {
    const { t, i18n } = useTranslation();
    const rule = rules.request.audio_chunk_overlap_sec;
    const value = request.audio_chunk_overlap_sec ?? 2;
    if (rule?.type !== "number" || typeof value !== "number") {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <div className="space-y-1">
      <p className="text-muted">{t("deformer.rights")} <Hint text={t("deformer.hint")} /></p>
      <label className="flex flex-wrap items-center gap-2">{t("deformer.overlap")}
        <input className="min-w-0 flex-1 accent-accent" type="range" min={rule.minimum} max={rule.maximum}
          step={0.1} value={value} onChange={e => onChange("request", "audio_chunk_overlap_sec", e.target.valueAsNumber)} />
        <output className="tabnum">{value.toLocaleString(i18n.language)}</output>
      </label>
    </div>;
  },
};
