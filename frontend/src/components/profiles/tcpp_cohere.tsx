import { useTranslation } from "react-i18next";
import { cohereRelease, type ProfileModule, type ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

const languages = ["en", "fr", "de", "it", "es", "pt", "el", "nl", "pl", "zh", "ja", "ko", "vi", "ar"];

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tcpp_cohere", stages: ["asr"] },
  Renderer: function Renderer({ stage, model, release_id, session, request }: ProfileProps) {
    const { t, i18n } = useTranslation();
    const nano = model === "cohere-transcribe-2.0-nano";
    if (stage !== "asr" || release_id !== cohereRelease || (!nano && model !== "cohere-transcribe-2.0")
      || Object.keys(session).length || Object.keys(request).length) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    const names = new Intl.DisplayNames(i18n.language, { type: "language" });
    const list = new Intl.ListFormat(i18n.language).format(languages.map(code => names.of(code)!));
    return <div className="min-w-0 space-y-1 text-xs text-muted">
      <p className="text-text">
        {nano ? t("tcppCohere.nano") : t("tcppCohere.full")} <Hint text={list} />
      </p>
      <p>{t("tcppCohere.offline")}</p>
    </div>;
  },
};
