import { useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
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
  const [failedProvider, setFailedProvider] = useState<StyleProvider>();
  const writingRef = useRef(false);
  useEffect(() => {
    let active = true;
    requestStyle(provider, revision, "list").then(reply => {
      if (!active) return;
      const id = checkedCatalog(reply).undo_operation;
      setOperation(id ? { provider, id } : undefined);
    }).catch(() => { if (active) setFailedProvider(provider); });
    return () => { active = false; };
  }, [provider, revision]);
  if (failedProvider === provider) return <p role="alert">{t("manner.failed")}</p>;
  if (operation?.provider !== provider) return null;
  return <StyleUndoControl key={operation.id} provider={provider} revision={revision}
    id={operation.id} writingRef={writingRef} />;
}

export function StyleUndoControl({ provider, revision, id, writingRef, onClose }: {
  provider: StyleProvider; revision: number; id: string;
  writingRef: { current: boolean }; onClose?: () => void;
}) {
  const { t } = useTranslation();
  const [confirmed, setConfirmed] = useState(false);
  const [submitted, setSubmitted] = useState(false);
  const [error, setError] = useState(false);
  const active = useRef(false);
  useLayoutEffect(() => {
    active.current = true;
    return () => { active.current = false; };
  }, []);
  if (error) return <p role="alert">{t("manner.failed")}</p>;
  if (submitted) return null;
  return <div data-mcp-secret="style-undo" className="flex flex-wrap gap-2">
    <label><input type="checkbox" checked={confirmed} onChange={event => setConfirmed(event.target.checked)} />{t("manner.undo")}</label>
    <button type="button" disabled={!confirmed} onClick={async () => {
      if (!confirmed || writingRef.current) return;
      writingRef.current = true;
      setSubmitted(true);
      try {
        await requestStyle(provider, revision, { undo: { undo_operation: id, confirmed: true } });
      } catch {
        writingRef.current = false;
        setError(true);
        return;
      }
      if (!onClose || !active.current) writingRef.current = false;
      if (active.current) onClose?.();
    }}>{t("speech.undo")}</button>
  </div>;
}
