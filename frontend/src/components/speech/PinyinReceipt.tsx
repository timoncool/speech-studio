import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { syllable, type Hearing, type Receipt, type StressClient } from "../../lib/stressAudition";

export default function PinyinReceipt({ client, reload }: { client: StressClient; reload: () => void }) {
  const { t, i18n } = useTranslation();
  const [row, setRow] = useState<Receipt>();
  const [draft, setDraft] = useState("");
  const [failed, setFailed] = useState(false);
  const [saving, setSaving] = useState(false);
  const region = useRef<HTMLElement>(null);

  useEffect(() => {
    let active = true;
    client.receipt().then(result => { if (active) setRow(result); }, () => { if (active) setFailed(true); });
    return () => { active = false; };
  }, [client]);

  useEffect(() => {
    function protect(event: ClipboardEvent) {
      const root = region.current;
      if (!root) return;
      const selection = document.getSelection();
      if (root.contains(event.target as Node) || selection?.containsNode(root, true)
        || (selection?.anchorNode && root.contains(selection.anchorNode))) {
        event.clipboardData?.clearData();
        event.preventDefault();
        event.stopImmediatePropagation();
      }
    }
    window.addEventListener("copy", protect, true);
    window.addEventListener("cut", protect, true);
    return () => {
      window.removeEventListener("copy", protect, true);
      window.removeEventListener("cut", protect, true);
    };
  }, []);

  async function save(change: Hearing) {
    if (saving || !row) return;
    setSaving(true);
    try {
      await client.receipt(change);
      reload();
    } catch {
      setFailed(true);
      setSaving(false);
    }
  }

  if (!row) return failed ? <p role="alert">{t("stressTrial.unavailable")}</p> : <p role="status">{t("stressTrial.wait")}</p>;
  const heard = row.assessment;
  return <section ref={region} data-mcp-secret="" data-person-only="" data-mcp-pronunciation="hint"
    className="grid gap-2" onDragStart={event => event.preventDefault()}>
    <div>
      <p>{row.literal} ({row.start.toLocaleString(i18n.language)}–{row.end.toLocaleString(i18n.language)})</p>
      <p>{t("stressTrial.requested")} {row.requested_pinyin}</p>
      {row.lexical_hint && <p>{t("stressTrial.hint")} {row.lexical_hint}</p>}
    </div>
    <fieldset className="flex flex-wrap gap-2 border-t pt-2" disabled={saving || failed}>
      <legend>{t("stressTrial.personal")}</legend>
      <p className="w-full">{heard === null ? t("stressTrial.unheard") : heard.kind === "uncertain"
        ? t("stressTrial.unsure") : heard.pinyin}</p>
      <label>{t("stressTrial.syllable")}<input autoComplete="off" spellCheck={false} value={draft}
        onInput={event => setDraft(event.currentTarget.value)} /></label>
      <button type="button" disabled={!syllable(draft)} onClick={() => save({ kind: "reading", pinyin: draft })}>
        {t("stressTrial.save")}
      </button>
      <button type="button" onClick={() => save({ kind: "uncertain" })}>{t("stressTrial.unsure")}</button>
      <button type="button" onClick={() => save(null)}>{t("stressTrial.clear")}</button>
    </fieldset>
    {saving && <p role="status">{t("stressTrial.wait")}</p>}
    {failed && <><p role="alert">{t("stressTrial.unsaved")}</p>
      <button type="button" onClick={reload}>{t("stressTrial.refresh")}</button></>}
  </section>;
}
