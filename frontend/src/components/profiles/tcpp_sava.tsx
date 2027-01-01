import { useTranslation } from "react-i18next";
import type { ProfileModule } from "../../lib/modelRoutes";
import Hint from "../Hint";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tcpp_sava", stages: ["live"] },
  Renderer: function Sava({ stage, selectedReleaseId, release_id, session, request, rules }) {
    const { t, i18n } = useTranslation();
    if (stage !== "live" || !release_id || release_id !== selectedReleaseId
      || [session, request, rules?.session, rules?.request].some(fields =>
        !fields || typeof fields !== "object" || Array.isArray(fields) || Object.keys(fields).length)) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <div className="min-w-0 space-y-1 wrap-anywhere text-xs text-muted">
      <p>{t("sava.frames", { ms: (40).toLocaleString(i18n.language) })}{" "}
        <Hint text={t("sava.hint", { khz: (16).toLocaleString(i18n.language), frames: (3).toLocaleString(i18n.language) })} />
      </p>
      <p>{t("sava.threshold")}</p>
    </div>;
  },
};
