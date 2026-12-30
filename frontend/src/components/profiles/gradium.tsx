import { useTranslation } from "react-i18next";
import type { ProfileModule } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "gradium", stages: ["tts"] },
  Renderer: function Gradium({ unavailableModel: candidateModel, stage, release_id, allowed }) {
    const { t } = useTranslation();
    if (allowed || release_id || stage !== "tts" || !candidateModel) {
      return <p role="status" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <div role="status" className="min-w-0 space-y-1 wrap-anywhere">
      <p className="text-warn">{t("modelGradium.missing", { model: candidateModel })}</p>
      <p>{candidateModel === "gradium_phonon_31m_en_q8_0" ? t("modelGradium.small") : t("modelGradium.large")}</p>
      <p className="text-muted">{t("modelGradium.limits")}</p>
    </div>;
  },
};
