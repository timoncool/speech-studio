import { useTranslation } from "react-i18next";
import type { Fields, ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

function validRequest(request: Readonly<Fields>) {
  const window = request.audio_chunk_duration_sec ?? 2.72;
  if (typeof window !== "number" || !Number.isFinite(window) || window < 0.5 || window > 30) return false;
  return Object.entries(request).every(([key, value]) => {
    switch (key) {
      case "steps": return typeof value === "number" && Number.isInteger(value) && value >= 1 && value <= 16;
      case "seed": return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
      case "solver": return value === "euler" || value === "midpoint";
      case "audio_chunk_duration_sec": return value === window;
      case "audio_chunk_overlap_sec": return typeof value === "number" && value >= 0 && value < window;
      default: return false;
    }
  });
}

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "overtone", stages: ["ops"] },
  Renderer: function Renderer({ stage, session, request, release_id }: ProfileProps) {
    const { t } = useTranslation();
    if (stage !== "ops" || Object.keys(session).length || !validRequest(request)) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <div className="flex flex-wrap items-center gap-1 text-muted">
      {t("overtone.format")}<Hint text={t("overtone.hint")} />
      {!release_id && <span role="status" className="text-warn">{t("overtone.missing")}</span>}
    </div>;
  },
};
