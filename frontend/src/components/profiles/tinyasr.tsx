import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import { useTalkPrefs } from "../../lib/talkPrefs";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tinyasr", stages: ["asr", "live"] },
  Renderer: function Renderer({ stage, release_id, session, request, rules }: ProfileProps) {
    const { t } = useTranslation();
    const { lang } = useTalkPrefs();
    if ((stage !== "asr" && stage !== "live") || !release_id.trim()
      || [session, request, rules.session, rules.request].some(fields => Object.keys(fields).length > 0)) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    if (stage === "asr") {
      return <p role="status" className="text-xs text-muted wrap-anywhere">{t("modelTinyAsr.file")}</p>;
    }
    if (!["ru", "en", "uk"].includes(lang)) {
      return <p role="alert" className="text-xs text-warn wrap-anywhere">{t("modelTinyAsrLive.language")}</p>;
    }
    return <p role="status" className="text-xs text-muted wrap-anywhere">
      {t("modelTinyAsrLive.session", { lang: lang.toUpperCase() })}
    </p>;
  },
};
