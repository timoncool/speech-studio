import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";
import Hint from "../Hint";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tcpp_diar", stages: ["asr"] },
  Renderer: function Renderer({ stage, release_id, session, request }: ProfileProps) {
    const { t } = useTranslation();
    if (stage !== "asr" || release_id !== "dfb4385f5adcd8a108821404b787dbf3835b4590"
      || Object.keys(session).length || Object.keys(request).length) {
      return <p role="alert" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <div className="flex min-w-0 flex-wrap items-center gap-1 text-muted">
      <span>{t("tcppDiar.scope")}</span>
      <Hint text={t("tcppDiar.hint")} />
    </div>;
  },
};
