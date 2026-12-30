import { useTranslation } from "react-i18next";
import type { ProfileModule } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "drama_nv", stages: ["tts"] },
  Renderer: function Renderer({ stage, allowed, release_id, unavailableModel }) {
    const { t } = useTranslation();
    return <p role="status" className="text-warn wrap-anywhere">
      {stage === "tts" && !allowed && release_id === "" && unavailableModel === "fish_drama3_ru_en_nvfp4"
        ? t("dramaNv.unavailable") : t("speech.engineUnavailable")}
    </p>;
  },
};
