import { useTranslation } from "react-i18next";
import { smartTurnRelease, type ProfileModule } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tcpp_turn", stages: ["live"] },
  Renderer: function SmartTurn({ stage, model, release_id, session, request }) {
    const { t } = useTranslation();
    if (stage !== "live" || model !== "smart-turn" || release_id !== smartTurnRelease
      || Object.keys(session).length || Object.keys(request).length) {
      return <p role="alert" className="text-xs text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return (
      <p className="wrap-anywhere text-xs leading-relaxed text-muted">
        {t("talk.tcppTurnPause")}
      </p>
    );
  },
};
