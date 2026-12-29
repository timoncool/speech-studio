import { useCallback, useId, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { ChevronDown } from "lucide-react";
import { activeTake, type Block, type QcCheck, type SpeechProject, type WordOp } from "../../lib/speech";
import { errorText } from "../../lib/voices";
import HeardDiff from "./HeardDiff";

export type DiagnosticActivity = {
  subscribe(listener: () => void): () => void;
  read(): { busy: boolean };
  isBusy(): boolean;
};

type Props = {
  blocks: Block[];
  status: SpeechProject["status"];
  activity?: DiagnosticActivity;
  isCurrent?: () => boolean;
  onJump: (id: string) => void;
};

const clean = (word: string | null) => word?.replace(/[\p{Cc}\p{Cf}]/gu, "").trim();
const excerpt = (word: string) => word.replace(/^(.{48}).+$/su, "$1…");

function examples(qc: QcCheck) {
  const pairs: WordOp[] = [];
  let partial = false;
  if (qc.off) {
    for (const step of qc.off.slice(0, 64)) {
      if (step.op !== "substituted") continue;
      const expected = clean(step.expected);
      const heard = clean(step.heard);
      if (!expected || !heard || expected === heard) continue;
      const left = excerpt(expected);
      const right = excerpt(heard);
      if (left !== expected || right !== heard) partial = true;
      pairs.push({ op: "substituted", expected: left, heard: right });
      if (pairs.length === 3) break;
    }
  }
  return { pairs, partial: partial || pairs.length < qc.substituted };
}

function Substitutions({ blocks, status, activity, isCurrent, onJump }: Required<Props>) {
  const { t, i18n } = useTranslation();
  const subscribe = useCallback((notify: () => void) => activity.subscribe(notify), [activity]);
  // The activity reader may allocate a new object on every call. Only the live verdict is a store snapshot.
  const current = () => {
    try {
      return activity.read().busy === false && activity.isBusy() === false && isCurrent() === true;
    } catch (error) {
      return errorText(error);
    }
  };
  const available = useSyncExternalStore(subscribe, current);
  if (!status || available !== true) {
    return (
      <p role="status" className="break-words text-[var(--color-muted)]">
        {t("quality.recognitionAdvisoryUnavailable", { defaultValue: "Saved recognition results are unavailable." })}
        {typeof available === "string" && ` ${available}`}
      </p>
    );
  }

  const rows = [];
  let omitted = 0;
  for (const [index, block] of blocks.entries()) {
    const state = status[block.id];
    if (block.hidden || state?.state !== "ready" || !state.key?.trim()) continue;
    const take = activeTake(block);
    if (!take || take.key !== state.key || take.text !== block.text) continue;
    const qc = take.qc;
    if (qc?.text_checked !== true || qc.passed !== true || qc.similar === false || qc.issues.length || !(qc.substituted > 0)) continue;
    if (rows.length === 20) {
      omitted++;
      continue;
    }
    rows.push({ id: block.id, number: index + 1, take: take.n, count: qc.substituted, ...examples(qc) });
  }

  if (!rows.length) return <p>{t("quality.recognitionAdvisoryNone", { defaultValue: "No substitutions in checked, passed takes." })}</p>;
  const numbers = new Intl.NumberFormat(i18n.language);
  return (
    <>
      <ul className="space-y-2">
        {rows.map((row) => (
          <li key={row.id} className="space-y-1">
            <button type="button" onClick={() => { if (current() === true) onJump(row.id); }}
              className="rounded text-left text-[var(--color-accent)] hover:underline focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]">
              {t("quality.recognitionAdvisoryJump", {
                defaultValue: "Go to block {{block}}, take {{take}}", block: numbers.format(row.number), take: numbers.format(row.take),
              })}
            </button>
            <span className="ml-2 text-[var(--color-muted)]">({numbers.format(row.count)})</span>
            {row.pairs.length ? (
              <>
                <HeardDiff off={row.pairs} wrap />
                {row.partial && <p className="text-[var(--color-muted)]">{t("quality.recognitionAdvisoryPartial", { defaultValue: "Only part of the substitutions is shown." })}</p>}
              </>
            ) : <p className="text-[var(--color-muted)]">{t("quality.recognitionAdvisoryNoExamples", { defaultValue: "No saved examples to show." })}</p>}
          </li>
        ))}
      </ul>
      {omitted > 0 && <p>{t("quality.recognitionAdvisoryLimit", { defaultValue: "Additional takes not shown: {{n}}.", n: numbers.format(omitted) })}</p>}
    </>
  );
}

export default function RecognitionAdvisory({ blocks, status, activity, isCurrent, onJump }: Props) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const panel = useId();
  if (!activity || !isCurrent) return null;
  return (
    <section className="rounded-lg border border-[var(--color-border)] text-[12px]">
      <button type="button" aria-expanded={open} aria-controls={panel} onClick={() => setOpen(!open)}
        className="flex w-full items-center gap-2 rounded-lg px-3 py-2 text-left font-semibold hover:bg-[var(--color-surface-2)] focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]">
        <ChevronDown size={14} aria-hidden className={open ? "shrink-0" : "shrink-0 -rotate-90"} />
        {t("quality.recognitionAdvisory", { defaultValue: "Saved recognition substitutions in passed takes" })}
      </button>
      <div id={panel} hidden={!open} className="space-y-2 px-3 pb-2">
        {open && (
          <>
            <p className="text-[var(--color-muted)]">{t("quality.recognitionAdvisoryHint", {
              defaultValue: "Speech recognition can be wrong. It does not check tone, stress or pauses.",
            })}</p>
            <Substitutions blocks={blocks} status={status} activity={activity} isCurrent={isCurrent} onJump={onJump} />
          </>
        )}
      </div>
    </section>
  );
}
