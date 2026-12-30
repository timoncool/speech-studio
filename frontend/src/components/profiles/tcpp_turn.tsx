import { useTranslation } from "react-i18next";
import type { ProfileModule } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tcpp_turn", stages: ["live"] },
  Renderer: function SmartTurn({ stage, release_id, session, request }) {
    const { t, i18n } = useTranslation();
    if (stage !== "live" || release_id !== "c298dfe77553dc2f15a2b2ffee6d256abf96e82a"
      || Object.keys(session).length || Object.keys(request).length) {
      return <p role="alert" className="text-xs text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return (
      <p className="wrap-anywhere text-xs leading-relaxed text-muted">
        {t("talk.tcppTurnPause", { threshold: (0.5).toLocaleString(i18n.language, { style: "percent" }) })}
      </p>
    );
  },
};
