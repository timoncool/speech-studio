import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "spk", stages: ["asr"] },
  Renderer: function Renderer({ stage, session, request, rules }: ProfileProps) {
    const { t } = useTranslation();
    if (stage !== "asr" || [session, request, rules.session, rules.request].some(fields => Object.keys(fields).length)) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <div className="min-w-0 space-y-1 wrap-anywhere text-xs">
      <p className="text-muted">{t("modelSpk.source")} <Hint text={t("modelSpk.scope")} /></p>
      <p role="status" className="text-warn">{t("modelSpk.missingRelease")}</p>
    </div>;
  },
};
