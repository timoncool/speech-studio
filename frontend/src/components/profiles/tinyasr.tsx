import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tinyasr", stages: ["asr"] },
  Renderer: function Renderer({ stage, release_id, session, request }: ProfileProps) {
    const { t } = useTranslation();
    if (stage !== "asr" || !release_id.trim() || Object.keys(session).length || Object.keys(request).length) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <p className="text-xs text-muted wrap-anywhere">{t("modelTinyAsr.file")}</p>;
  },
};
