import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

const full = "c5ee570b152bafdede71a08da15a10526d889209";
const nano = "e964315c3683c5c767418452ccce0819f455ac11";
const languages = ["en", "fr", "de", "it", "es", "pt", "el", "nl", "pl", "zh", "ja", "ko", "vi", "ar"];

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tcpp_cohere", stages: ["asr"] },
  Renderer: function Renderer({ stage, release_id, session, request }: ProfileProps) {
    const { t, i18n } = useTranslation();
    if (stage !== "asr" || (release_id !== full && release_id !== nano)
      || Object.keys(session).length || Object.keys(request).length) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    const names = new Intl.DisplayNames(i18n.language, { type: "language" });
    const list = new Intl.ListFormat(i18n.language).format(languages.map(code => names.of(code)!));
    return <div className="min-w-0 space-y-1 text-xs text-muted">
      <p className="text-text">
        {release_id === nano ? t("tcppCohere.nano") : t("tcppCohere.full")} <Hint text={list} />
      </p>
      <p>{t("tcppCohere.offline")}</p>
    </div>;
  },
};
