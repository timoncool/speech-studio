import { useContext, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ActingContext } from "../../lib/performance/editor";
import { checkedCatalog, requestStyle, type StyleProvider } from "../../lib/performance/roleStyles";

export default function StyleUndoNotice() {
  const editor = useContext(ActingContext);
  return editor?.style ? <Undo key={JSON.stringify([editor.pid, editor.revision])} provider={editor.style} revision={editor.revision} /> : null;
}

function Undo({ provider, revision }: { provider: StyleProvider; revision: number }) {
  const { t } = useTranslation();
  const [operation, setOperation] = useState<{ provider: StyleProvider; id: string }>();
  const [confirmed, setConfirmed] = useState(false);
  const [error, setError] = useState(false);
  const pending = useRef(false);
  useEffect(() => {
    let active = true;
    requestStyle(provider, revision, "list").then(reply => {
      if (!active) return;
      const id = checkedCatalog(reply).undo_operation;
      setConfirmed(false);
      setOperation(id ? { provider, id } : undefined);
    }).catch(() => { if (active) setError(true); });
    return () => { active = false; };
  }, [provider, revision]);
  if (error) return <p role="alert">{t("manner.failed")}</p>;
  if (operation?.provider !== provider) return null;
  return <div className="flex flex-wrap gap-2">
    <label><input type="checkbox" checked={confirmed} onChange={event => setConfirmed(event.target.checked)} />{t("manner.undo")}</label>
    <button type="button" disabled={!confirmed} onClick={async () => {
      if (!confirmed || pending.current) return;
      pending.current = true;
      setOperation(undefined);
      try {
        await requestStyle(provider, revision, { undo: { undo_operation: operation.id, confirmed: true } });
      } catch {
        setError(true);
      }
    }}>{t("speech.undo")}</button>
  </div>;
}
