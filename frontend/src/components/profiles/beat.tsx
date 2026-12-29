import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "beat", stages: ["ops"] },
  Renderer: function Renderer({ stage, session, request }: ProfileProps) {
    const { t } = useTranslation();
    if (stage !== "ops" || Object.keys(session).length || Object.keys(request).length) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <span className="inline-flex items-center gap-1 text-muted">
      {t("beat.format")}<Hint text={t("beat.hint")} />
    </span>;
  },
};
