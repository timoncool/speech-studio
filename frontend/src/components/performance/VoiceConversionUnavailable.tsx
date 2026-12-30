import { useTranslation } from "react-i18next";

export default function VoiceConversionUnavailable() {
  const { t } = useTranslation();
  return <p className="text-xs text-[var(--color-muted)]">{t("fk046.conversion")}</p>;
}
