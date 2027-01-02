import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AlertTriangle, Loader2, X, XCircle } from "lucide-react";
import { openSettings } from "../../lib/settingsNav";
import { speechApi, type Block, type LintIssue } from "../../lib/speech";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";

type Detail = Record<string, unknown>;

function category({ kind }: LintIssue) {
  switch (kind) {
    case "engine":
    case "engine_unavailable": return "unavailable";
    case "language":
    case "direction_ignored":
    case "tags_ignored":
    case "marks_ignored": return "unsupported";
    case "no_voice":
    case "voice_missing":
    case "ref_text": return "voice";
    default: return "text";
  }
}

/** The script checked before voicing: each block's problems, an error first, and a click goes to the block. */
export default function LintDialog({ pid, blocks, onJump, onClose }: { pid: string; blocks: Block[]; onJump: (id: string) => void; onClose: () => void }) {
  const { t, i18n } = useTranslation();
  const number = new Intl.NumberFormat(i18n.language);
  const dialog = useRef<HTMLDivElement>(null);
  const [issues, setIssues] = useState<LintIssue[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEscapeLayer(onClose, true, true, dialog);
  useLayoutEffect(() => { dialog.current?.focus(); }, []);
  useEffect(() => { speechApi.lint(pid).then((r) => setIssues(r.issues), (e: unknown) => setError(errorText(e))); }, [pid]);
  const say = (i: LintIssue): string => {
    const d = (i.detail ?? {}) as Detail;
    const list = (v: unknown) => (Array.isArray(v) ? v.map((x) => (typeof x === "object" && x ? String((x as Detail).rule ?? "") : String(x))).join(", ") : String(v ?? ""));
    switch (i.kind) {
      case "engine_unavailable": return t("lint.engine_unavailable", { engine: d.engine, why: d.why });
      case "language": return t("lint.language", { engine: d.engine, lang: d.lang });
      case "no_voice": return t("lint.no_voice", { engine: d.engine });
      case "voice_missing": return t("lint.voice_missing", { voice: d.voice });
      case "ref_text": return t("lint.ref_text", { engine: d.engine, voice: d.voice });
      case "direction_ignored": return t("lint.direction_ignored", { engine: d.engine });
      case "tags_ignored": return t("lint.tags_ignored", { engine: d.engine, tags: list(d.tags) });
      case "marks_ignored": return t("lint.marks_ignored", { engine: d.engine });
      case "unread": return t("lint.unread", { words: list(i.detail) });
      case "dictionary": return t("lint.dictionary", { rules: list(i.detail) });
      case "prepare": return t("lint.prepare", { detail: String(i.detail) });
      case "engine": return t("lint.engine", { engine: String(i.detail) });
      case "markup": return t(`lint.markup_${String(d.problem) as "pause"}`, { text: d.text });
      default: return t("lint.empty");
    }
  };
  const errors = issues?.filter((i) => i.level === "error").length ?? 0;
  const warns = (issues?.length ?? 0) - errors;
  const categories = new Set(issues?.map(category));
  const textStatus = categories.has("text") ? "review" : issues?.some(i => i.kind === "engine") ? "incomplete" : "clean";
  const order = blocks.filter((b) => issues?.some((i) => i.block === b.id));
  return (
    <div className="fixed inset-0 z-[60] grid place-items-center bg-[var(--scrim)] p-4" onClick={onClose}>
      <div ref={dialog} tabIndex={-1} role="dialog" aria-modal="true" aria-label={t("lint.title")} onClick={(e) => e.stopPropagation()}
        className="w-[min(94vw,720px)] max-h-[86vh] flex flex-col rounded-xl glass-panel anim-pop overflow-hidden">
        <div className="flex items-center gap-2 px-4 py-3 border-b border-[var(--color-border)]">
          <h2 className="font-semibold">{t("lint.title")}</h2>
          {issues && <span className="text-[12px] text-[var(--color-muted)] tabnum">{t("lint.count", { errors: number.format(errors), warns: number.format(warns) })}</span>}
          <button onClick={onClose} className="ml-auto p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={16} /></button>
        </div>
        <div className="flex-1 min-h-0 overflow-y-auto px-4 py-3 space-y-2">
          {error && <p role="alert" className="text-[12px] text-[var(--color-warn)]">{error}</p>}
          {!issues && !error && <Loader2 size={16} className="animate-spin text-[var(--color-muted)]" />}
          {issues && <>
            <div role="status" className="space-y-1 text-[13px]">
              <p><strong>{t("uxpronounce.text")}</strong> · {t(`uxpronounce.${textStatus}`)}</p>
              <p>{categories.has("unavailable") ? t("uxpronounce.unavailable") : t("uxpronounce.unverified")}</p>
            </div>
            <button type="button" className="rounded-md border border-[var(--color-border)] px-2 py-1 text-[12px]"
              onClick={() => { onClose(); openSettings("models"); }}>{t("speech.openModels")}</button>
            <details className="text-[12px] text-[var(--color-muted)]">
              <summary className="cursor-pointer">{t("uxpronounce.tags")}</summary>
              <p>{t("tags.legendPlain")} {t("tags.universal")}</p>
            </details>
          </>}
          {order.map((b) => (
            <button key={b.id} onClick={() => { onJump(b.id); onClose(); }} data-mcp-row={`block ${blocks.indexOf(b) + 1} ${b.speaker}`}
              className="w-full text-left rounded-lg border border-[var(--color-border)] hover:border-[var(--color-accent)] px-3 py-2 space-y-1 [overflow-wrap:anywhere]">
              <span className="block text-[11px] text-[var(--color-muted)]">{t("lint.block", { n: number.format(blocks.indexOf(b) + 1), speaker: b.speaker })} · {b.text.slice(0, 80)}</span>
              {issues!.filter((i) => i.block === b.id).sort((x, y) => (x.level === y.level ? 0 : x.level === "error" ? -1 : 1)).map((i, k) => (
                <span key={k} className={`flex items-start gap-1.5 text-[12px] ${i.level === "error" ? "text-[var(--color-warn)]" : "text-[var(--color-text)]"}`}>
                  {i.level === "error" ? <XCircle size={13} className="mt-0.5 shrink-0" /> : <AlertTriangle size={13} className="mt-0.5 shrink-0 text-[var(--color-muted)]" />}
                  <span><strong>{t(`uxpronounce.${category(i)}`)}</strong> · {say(i)}</span>
                </span>
              ))}
              <span className="block text-[12px] text-[var(--color-accent)]">{t("uxpronounce.jump")}</span>
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}
