import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import { useTalkPrefs } from "../../lib/talkPrefs";
import tinyAsrLanguages from "../../lib/tinyAsrPackLanguages.json";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tinyasr", stages: ["asr", "live"] },
  Renderer: function Renderer({ model, stage, release_id, session, request, rules }: ProfileProps) {
    const { t } = useTranslation();
    const { lang } = useTalkPrefs();
    if (!model || !Object.hasOwn(tinyAsrLanguages, model) || (stage !== "asr" && stage !== "live") || !release_id.trim()
      || [session, request, rules.session, rules.request].some(fields => Object.keys(fields).length > 0)) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    if (stage === "asr") {
      return <p role="status" className="text-xs text-muted wrap-anywhere">{t("modelTinyAsr.file")}</p>;
    }
    if (!tinyAsrLanguages[model as keyof typeof tinyAsrLanguages].includes(lang)) {
      return <p role="alert" className="text-xs text-warn wrap-anywhere">{t("modelTinyAsrLive.language")}</p>;
    }
    return <p role="status" className="text-xs text-muted wrap-anywhere">
      {t("modelTinyAsrLive.session", { lang: lang.toUpperCase() })}
    </p>;
  },
};
