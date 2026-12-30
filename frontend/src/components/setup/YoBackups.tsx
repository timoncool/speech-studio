import { useTranslation } from "react-i18next";
import type { SetupStatus } from "../../lib/api";

export default function YoBackups({ info }: { info: SetupStatus["yoBackups"] }) {
  const { t, i18n } = useTranslation();
  if (info === undefined) return null;
  if ("unavailable" in info) return <p role="status" className="text-xs text-warn">{t("yoBackups.unavailable")}</p>;
  return (
    <div className="mt-1 space-y-1 text-[11px] [overflow-wrap:anywhere]">
      <p>{t("yoBackups.user")}</p>
      <code className="block select-text">{info.userPath}</code>
      {info.count === null ? <p role="status" className="text-warn">{t("yoBackups.unavailable")}</p>
        : info.count > 0 && (
          <div role="status">
            <p className="font-medium">{t("yoBackups.saved", { n: info.count.toLocaleString(i18n.language) })}</p>
            <code className="block select-text">{info.folder}</code>
            <p>{t("yoBackups.restore")}</p>
          </div>
        )}
    </div>
  );
}
