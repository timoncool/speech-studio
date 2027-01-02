import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Trash2 } from "lucide-react";
import { api, SetupError, type SetupComponent, type SetupStatus } from "../lib/api";
import { fmtBytes } from "../lib/format";
import ConfirmDialog from "./ConfirmDialog";
import { useDownloadErrorText } from "../lib/setupText";

// Удалить скачанный компонент (и недокачанный остаток) с подтверждением, сколько места освободится.
export default function RemoveComponent({ c, disabled, onDone, onError }: {
  c: SetupComponent;
  disabled?: boolean;
  onDone: (status: SetupStatus, freed: number) => void;
  onError: (msg: string) => void;
}) {
  const { t } = useTranslation();
  const errText = useDownloadErrorText();
  const [open, setOpen] = useState(false);
  if (c.delivery !== "download" || c.bytesOnDisk <= 0) return null;
  // Ошибка удаления остаётся в окне подтверждения (ConfirmDialog показывает её сам); частичные отказы
  // по файлам уходят вызывающему, окно при этом закрывается.
  const confirm = async () => {
    try {
      const r = await api.setupRemove([c.id]);
      onDone(r.status, r.freedBytes);
      if (r.errors.length > 0) onError(`${t("downloads.removeErrors")} · ${r.errors.join("; ")}`);
      setOpen(false);
    } catch (e) {
      throw new Error(e instanceof SetupError ? `${errText(e.code)} · ${e.detail}` : String(e), { cause: e });
    }
  };
  return (
    <>
      <button onClick={() => setOpen(true)} disabled={disabled} title={t("downloads.remove")} aria-label={t("downloads.remove")}
        className="shrink-0 inline-flex items-center px-1.5 py-1 rounded-md border border-[var(--color-border)] text-[var(--color-muted)] hover:border-[var(--color-bad)] hover:text-[var(--color-bad)] disabled:opacity-40">
        <Trash2 size={12} />
      </button>
      {open && (
        <ConfirmDialog danger
          title={t("downloads.removeTitle", { name: c.name })}
          message={t("downloads.removeConfirm", { size: fmtBytes(c.bytesOnDisk) })}
          confirmLabel={t("downloads.remove")}
          onConfirm={confirm} onCancel={() => setOpen(false)} />
      )}
    </>
  );
}
