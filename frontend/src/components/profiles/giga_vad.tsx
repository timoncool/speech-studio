import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "giga_vad", stages: ["asr"] },
  Renderer: function Renderer({ stage, release_id, request, session }: ProfileProps) {
    const { t, i18n } = useTranslation();
    if (stage !== "asr" || release_id !== "02bb829817f9ae563a8ca8c6b91bb42f62e11524"
      || Object.keys(request).length || Object.keys(session).length) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    const number = new Intl.NumberFormat(i18n.language);
    return <div className="min-w-0 space-y-1 text-xs text-muted">
      <p className="text-text">{t("gigaVad.title")} <Hint text={t("gigaVad.hint")} /></p>
      <p>{t("gigaVad.thresholds", {
        start: number.format(0.5), stop: number.format(0.35), ms: number.format(100),
      })}</p>
      <p>{t("gigaVad.review")}</p>
    </div>;
  },
};
