import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tinyasr", stages: ["asr"] },
  Renderer: function Renderer({ stage, release_id, session, request, rules }: ProfileProps) {
    const { t } = useTranslation();
    if (stage !== "asr" || !release_id.trim()
      || [session, request, rules.session, rules.request].some(fields => Object.keys(fields).length > 0)) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <p role="status" className="text-xs text-muted wrap-anywhere">{t("modelTinyAsr.file")}</p>;
  },
};
