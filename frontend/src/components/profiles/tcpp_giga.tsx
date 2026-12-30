import { useTranslation } from "react-i18next";
import type { ProfileModule } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "tcpp_giga", stages: ["asr"] },
  Renderer({ stage, release_id, session, request, allowed }) {
    const { t } = useTranslation();
    const v4 = release_id === "442d9ac7b0e71f6db48ad8021600a51bf48509c8";
    const multilingual = release_id === "900498822f139362454a97a487a9e9778ca57b01";
    if (!allowed || stage !== "asr" || (!v4 && !multilingual)
      || Object.keys(session).length || Object.keys(request).length) {
      return <p role="status" className="text-warn">{t("speech.engineUnavailable")}</p>;
    }
    return <div className="min-w-0 space-y-1 text-xs wrap-anywhere" role="status">
      <p className="text-text">{v4 ? t("tcppGiga.v4") : t("tcppGiga.multilingual")}</p>
      <p className="text-muted">{t("tcppGiga.files")}</p>
    </div>;
  },
};
