import { useTranslation } from "react-i18next";
import type { ProfileModule } from "../../lib/modelRoutes";
import Hint from "../Hint";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tcpp_sava", stages: ["live"] },
  Renderer: function Sava({ stage, release_id, session, request }) {
    const { t, i18n } = useTranslation();
    if (stage !== "live" || release_id !== "14148ff23a26fb049b8491388b9b23c3ddd05834"
      || Object.keys(session).length || Object.keys(request).length) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <div className="flex min-w-0 items-center gap-1 text-[11px] text-muted">
      <span className="wrap-anywhere">{t("sava.frames", { ms: (40).toLocaleString(i18n.language) })}</span>
      <Hint text={t("sava.hint")} />
    </div>;
  },
};
