import { useTranslation } from "react-i18next";
import type { ProfileModule } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "fish_thinker", stages: ["asr", "live"] },
  Renderer: function FishThinker() {
    const { t } = useTranslation();
    return <p role="status" className="text-xs text-warn wrap-anywhere">{t("fishThinker.unavailable")}</p>;
  },
};
