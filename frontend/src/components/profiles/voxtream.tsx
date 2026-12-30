import { useTranslation } from "react-i18next";
import type { ProfileModule } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "voxtream", stages: ["tts"] },
  Renderer: function Renderer({ stage, release_id, allowed, unavailableModel }) {
    const { t } = useTranslation();
    if (stage !== "tts" || unavailableModel !== "voxtream3" || release_id || allowed) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <div role="status" className="min-w-0 space-y-1 wrap-anywhere">
      <p className="text-warn">{t("voxtream.blocked")}</p>
      <p className="text-muted">{t("voxtream.reference")}</p>
      <p className="text-muted">{t("voxtream.language")}</p>
    </div>;
  },
};
