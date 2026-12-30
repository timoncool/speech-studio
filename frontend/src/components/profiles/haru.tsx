import { useTranslation } from "react-i18next";
import type { ProfileModule, ProfileProps } from "../../lib/modelRoutes";

export const { identity, Renderer }: ProfileModule = {
  identity: { slug: "haru", stages: ["duplex"] },
  Renderer: function Renderer({ stage, allowed, session, request }: ProfileProps) {
    const { t } = useTranslation();
    if (!allowed || stage !== "duplex" || Object.keys(session).length || Object.keys(request).length)
      return <p role="alert">{t("haru.contract")}</p>;
    return <p role="status">{t("haru.ready")}</p>;
  },
};
