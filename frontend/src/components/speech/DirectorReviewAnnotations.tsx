import { useEffect, useId, useMemo, useRef, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { named } from "../../lib/a11y";
import {
  annotationRangeProblem,
  deleteAnnotation,
  isRevisionConflict,
  listAnnotations,
  saveAnnotation,
  saveDecision,
  type AnnotationPlan,
  type DecisionSignal,
  type DirectorAnnotation,
  type ListenerDecision,
  type PlanKind,
  type RangeProblem,
  type ReviewDecisionSignal,
  type SignalDecision,
} from "../../lib/directorAnnotations";
import type { SpeechProject } from "../../lib/speech";
import { textareaText } from "../../lib/textareaSource";
import FieldDictation from "../FieldDictation";

type Props = {
  pid: string;
  project: SpeechProject;
  textOf: (id: string) => string;
  snapshot: string | null;
  revision: number | null;
  signals: ReviewDecisionSignal[];
};

type MarkForm = {
  id: string | null;
  chapter: string;
  start: string;
  end: string;
  kind: PlanKind;
  targetTempo: string;
  pauseMs: string;
  note: string;
  referenceBlock: string;
  referenceTake: string;
};

type MarkIssue = RangeProblem | "revisionConflict" | "saveFailed";
type DecisionIssue = "revisionConflict" | "saveFailed";
type FailedMark = { action: "save" } | { action: "delete"; id: string };
type DecisionDraft = { decision: ListenerDecision; remark: string; dirty: boolean };
type DecisionState = {
  drafts: Map<string, DecisionDraft>;
  confirmed: Map<string, SignalDecision>;
  issues: Map<string, DecisionIssue>;
};

const EMPTY_FORM: MarkForm = {
  id: null,
  chapter: "",
  start: "",
  end: "",
  kind: "note",
  targetTempo: "",
  pauseMs: "",
  note: "",
  referenceBlock: "",
  referenceTake: "",
};

const U32_MAX = 4_294_967_295;
const button = "rounded border border-[var(--color-border)] px-2 py-1 hover:text-[var(--color-accent)] disabled:opacity-50";
const field = "border border-[var(--color-border)] rounded bg-transparent px-1 py-0.5 text-[11px]";

function ReviewText({ id, label, value, disabled, targetKey, onChange }: {
  id: string;
  label: string;
  value: string;
  disabled: boolean;
  targetKey: string;
  onChange: (text: string) => void;
}) {
  const area = useRef<HTMLTextAreaElement>(null);
  return <>
    <label htmlFor={id} className="block text-[11px] text-[var(--color-muted)]">{label}</label>
    <div className="dictation-field">
      <textarea ref={area} id={id} className={`${field} w-full`} aria-label={label}
        rows={2} value={textareaText(value)} disabled={disabled} onChange={event => onChange(event.target.value)} />
      <FieldDictation inset area={area} value={value} targetKey={targetKey} disabled={disabled} onChange={onChange} />
    </div>
  </>;
}

function uintField(value: string, min: number, max: number): number | null {
  const trimmed = value.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const parsed = Number(trimmed);
  return Number.isSafeInteger(parsed) && parsed >= min && parsed <= max ? parsed : null;
}

function formFromAnnotation(annotation: DirectorAnnotation): MarkForm {
  const plan = annotation.plan;
  return {
    id: annotation.id,
    chapter: annotation.chapter,
    start: annotation.start_id,
    end: annotation.end_id,
    kind: plan.kind,
    targetTempo: plan.kind === "tempo" ? String(plan.target_wpm) : "",
    pauseMs: plan.kind === "pause" ? String(plan.pause_ms) : "",
    note: plan.kind === "note" ? plan.text : "",
    referenceBlock: plan.kind === "reference" ? plan.block_id : "",
    referenceTake: plan.kind === "reference" && plan.take !== null ? String(plan.take) : "",
  };
}

function planFromForm(form: MarkForm): AnnotationPlan | null {
  if (form.kind === "tempo") {
    const target = uintField(form.targetTempo, 1, U32_MAX);
    return target === null ? null : { kind: "tempo", target_wpm: target };
  }
  if (form.kind === "pause") {
    const pause = uintField(form.pauseMs, 0, 10_000);
    return pause === null ? null : { kind: "pause", pause_ms: pause };
  }
  if (form.kind === "note") {
    return form.note.trim() === "" ? null : { kind: "note", text: form.note };
  }
  if (form.referenceBlock === "") return null;
  if (form.referenceTake.trim() === "") {
    return { kind: "reference", block_id: form.referenceBlock, take: null };
  }
  const take = uintField(form.referenceTake, 0, U32_MAX);
  return take === null ? null : { kind: "reference", block_id: form.referenceBlock, take };
}

function sameDecision(draft: DecisionDraft, confirmed: SignalDecision): boolean {
  return draft.decision === confirmed.decision
    && (confirmed.remark === null ? "" : confirmed.remark) === draft.remark;
}

function initialDraft(confirmed: SignalDecision | undefined): DecisionDraft {
  if (!confirmed) return { decision: "dismiss", remark: "", dirty: false };
  return {
    decision: confirmed.decision,
    remark: confirmed.remark === null ? "" : confirmed.remark,
    dirty: false,
  };
}

function mergeSignals(prev: DecisionState, signals: ReviewDecisionSignal[]): DecisionState {
  const drafts = new Map(prev.drafts);
  const confirmed = new Map(prev.confirmed);
  let changed = false;
  for (const signal of signals) {
    if (signal.fingerprint === null) continue;
    const fingerprint = signal.fingerprint;
    if (signal.decision !== null) {
      const current = confirmed.get(fingerprint);
      if (!current || current.decision !== signal.decision.decision
          || current.remark !== signal.decision.remark) {
        confirmed.set(fingerprint, signal.decision);
        changed = true;
      }
    }
    const stored = confirmed.get(fingerprint);
    const draft = drafts.get(fingerprint);
    if (!draft) {
      drafts.set(fingerprint, initialDraft(stored));
      changed = true;
    } else if (!draft.dirty && stored) {
      const remark = stored.remark === null ? "" : stored.remark;
      if (draft.decision !== stored.decision || draft.remark !== remark) {
        drafts.set(fingerprint, { decision: stored.decision, remark, dirty: false });
        changed = true;
      }
    }
  }
  return changed ? { drafts, confirmed, issues: prev.issues } : prev;
}

function clearRevisionIssues(prev: DecisionState): DecisionState {
  const issues = new Map(prev.issues);
  let changed = false;
  for (const [fingerprint, issue] of issues) {
    if (issue === "revisionConflict") {
      issues.delete(fingerprint);
      changed = true;
    }
  }
  return changed ? { drafts: prev.drafts, confirmed: prev.confirmed, issues } : prev;
}

export default function DirectorReviewAnnotations(props: Props) {
  return <DirectorReviewAnnotationsForProject key={props.pid} {...props} />;
}

function DirectorReviewAnnotationsForProject({ pid, project, textOf, snapshot, revision, signals }: Props) {
  const { t, i18n } = useTranslation();
  const baseId = useId();
  const headingId = `${baseId}-heading`;
  const chapterId = `${baseId}-chapter`;
  const startId = `${baseId}-start`;
  const endId = `${baseId}-end`;
  const kindId = `${baseId}-kind`;
  const tempoId = `${baseId}-tempo`;
  const pauseId = `${baseId}-pause`;
  const noteId = `${baseId}-note`;
  const referenceBlockId = `${baseId}-reference-block`;
  const referenceTakeId = `${baseId}-reference-take`;

  const [annotations, setAnnotations] = useState<DirectorAnnotation[]>([]);
  const [invalidIds, setInvalidIds] = useState<Set<string>>(() => new Set());
  const [marksRevision, setMarksRevision] = useState<number | null>(null);
  const [loading, setLoading] = useState(true);
  const [markBusy, setMarkBusy] = useState(false);
  const [decisionBusy, setDecisionBusy] = useState<string | null>(null);
  const [loadIssue, setLoadIssue] = useState<DecisionIssue | null>(null);
  const [formIssue, setFormIssue] = useState<MarkIssue | null>(null);
  const [failedMark, setFailedMark] = useState<FailedMark | null>(null);
  const [formAttempted, setFormAttempted] = useState(false);
  const [savedNotice, setSavedNotice] = useState(false);
  const [form, setForm] = useState<MarkForm>(EMPTY_FORM);
  const [decisionRevision, setDecisionRevision] = useState<number | null>(revision);
  const [signalsSource, setSignalsSource] = useState(signals);
  const [reportSource, setReportSource] = useState({ snapshot, revision });
  const [decisionState, setDecisionState] = useState<DecisionState>(() => mergeSignals({
    drafts: new Map(),
    confirmed: new Map(),
    issues: new Map(),
  }, signals));
  const alive = useRef(true);
  const loadToken = useRef(0);
  const writeToken = useRef(0);

  if (signalsSource !== signals) {
    setSignalsSource(signals);
    setDecisionState(prev => mergeSignals(prev, signals));
  }
  if (reportSource.snapshot !== snapshot || reportSource.revision !== revision) {
    setReportSource({ snapshot, revision });
    if (snapshot !== null && revision !== null) {
      setDecisionRevision(revision);
      setDecisionState(prev => clearRevisionIssues(prev));
    } else {
      setDecisionRevision(null);
    }
  }

  const blocked = loading || markBusy || decisionBusy !== null;
  const number = new Intl.NumberFormat(i18n.language);
  const percent = new Intl.NumberFormat(i18n.language, { style: "percent", maximumFractionDigits: 1 });
  const label = (id: string) => {
    const text = textOf(id);
    return text || id;
  };

  const problemText: Record<MarkIssue, string> = {
    invalidOrder: t("directorMarksUi.invalidOrder"),
    differentChapters: t("directorMarksUi.differentChapters"),
    adjacentOnly: t("directorMarksUi.adjacentOnly"),
    rangeChanged: t("directorMarksUi.rangeChanged"),
    revisionConflict: t("directorMarksUi.revisionConflict"),
    saveFailed: t("directorMarksUi.saveFailed"),
  };
  const choiceText: Record<ListenerDecision, string> = {
    accept: t("directorMarksUi.keepSignal"),
    fix: t("directorMarksUi.requestChange"),
    dismiss: t("directorMarksUi.pendingDecision"),
  };

  useEffect(() => {
    alive.current = true;
    let active = true;
    const token = ++loadToken.current;
    listAnnotations(pid).then(result => {
      if (!active || token !== loadToken.current) return;
      setAnnotations(result.annotations);
      setInvalidIds(new Set(result.invalid_ids));
      setMarksRevision(result.revision);
      setLoadIssue(null);
      setLoading(false);
    }, (error: unknown) => {
      if (!active || token !== loadToken.current) return;
      setLoadIssue(isRevisionConflict(error) ? "revisionConflict" : "saveFailed");
      setLoading(false);
    });
    return () => {
      active = false;
      alive.current = false;
      loadToken.current++;
      writeToken.current++;
    };
  }, [pid]);

  const chapter = form.chapter === "" ? null
    : project.chapters.find(item => item.id === form.chapter) || null;
  const chapterBlocks = chapter ? chapter.blocks : [];
  const noteTarget = useMemo(() => {
    const start = chapter?.blocks.findIndex(block => block.id === form.start);
    const end = chapter?.blocks.findIndex(block => block.id === form.end);
    const range = chapter && start !== undefined && end !== undefined && start >= 0 && end >= start
      ? chapter.blocks.slice(start, end + 1).map(block => [block.id, block.text, textOf(block.id)])
      : [form.start, form.end].filter(id => id !== "").map(id =>
          [id, chapter?.blocks.find(block => block.id === id)?.text, textOf(id)]);
    return JSON.stringify([pid, marksRevision, form.id, form.chapter, form.start, form.end, range]);
  }, [pid, marksRevision, form.id, form.chapter, form.start, form.end, chapter, textOf]);
  const staleRangeIds = new Set<string>();
  for (const id of [form.start, form.end]) {
    if (id !== "" && !chapterBlocks.some(block => block.id === id)) staleRangeIds.add(id);
  }
  const referenceExists = form.referenceBlock !== ""
    && project.chapters.some(item => item.blocks.some(block => block.id === form.referenceBlock));
  const rangeProblem = annotationRangeProblem(project, form.chapter, form.start, form.end, form.kind);
  const liveProblem: MarkIssue | null = rangeProblem !== null
    ? rangeProblem
    : form.kind === "reference" && form.referenceBlock !== "" && !referenceExists
      ? "rangeChanged"
      : null;
  const hasPartialRange = form.start !== "" || form.end !== "";
  const displayedProblem = formIssue !== null
    ? formIssue
    : formAttempted || hasPartialRange
      ? liveProblem
      : form.kind === "reference" && form.referenceBlock !== "" && !referenceExists
        ? "rangeChanged"
        : null;
  const canSubmit = !blocked && marksRevision !== null && liveProblem === null;
  const decisionSignals = signals.filter((signal): signal is DecisionSignal => signal.fingerprint !== null);
  const decisionStale = snapshot !== null && revision !== null && decisionRevision === null;

  function changeForm(patch: Partial<MarkForm>) {
    setForm(prev => ({ ...prev, ...patch }));
    setSavedNotice(false);
    setFormIssue(null);
    setFailedMark(null);
  }

  function resetForm() {
    setForm(EMPTY_FORM);
    setFormIssue(null);
    setFailedMark(null);
    setFormAttempted(false);
    setSavedNotice(false);
  }

  function editMark(annotation: DirectorAnnotation) {
    setForm(formFromAnnotation(annotation));
    setFormIssue(null);
    setFailedMark(null);
    setFormAttempted(false);
    setSavedNotice(false);
  }

  function currentFormProblem(): RangeProblem | null {
    const problem = annotationRangeProblem(project, form.chapter, form.start, form.end, form.kind);
    if (problem !== null) return problem;
    if (form.kind === "reference" && (form.referenceBlock === ""
      || !project.chapters.some(item => item.blocks.some(block => block.id === form.referenceBlock)))) {
      return "rangeChanged";
    }
    return null;
  }

  async function submitMark() {
    if (blocked) return;
    setFormAttempted(true);
    const problem = currentFormProblem();
    if (problem !== null) {
      setFormIssue(problem);
      return;
    }
    if (marksRevision === null) {
      setFormIssue("revisionConflict");
      setFailedMark({ action: "save" });
      return;
    }
    const plan = planFromForm(form);
    if (plan === null) {
      setFormIssue("saveFailed");
      setFailedMark({ action: "save" });
      return;
    }
    const requestRevision = marksRevision;
    const token = ++writeToken.current;
    setMarkBusy(true);
    setSavedNotice(false);
    setFormIssue(null);
    setFailedMark(null);
    try {
      const input = form.id === null
        ? { revision: requestRevision, chapter: form.chapter, start_id: form.start, end_id: form.end, plan }
        : { revision: requestRevision, id: form.id, chapter: form.chapter, start_id: form.start, end_id: form.end, plan };
      const result = await saveAnnotation(pid, input);
      if (!alive.current || token !== writeToken.current) return;
      setAnnotations(prev => prev.some(annotation => annotation.id === result.annotation.id)
        ? prev.map(annotation => annotation.id === result.annotation.id ? result.annotation : annotation)
        : [...prev, result.annotation]);
      setInvalidIds(prev => {
        const next = new Set(prev);
        next.delete(result.annotation.id);
        return next;
      });
      setMarksRevision(prev => prev === null || result.revision > prev ? result.revision : prev);
      setForm(formFromAnnotation(result.annotation));
      setFormIssue(null);
      setFailedMark(null);
      setSavedNotice(true);
      setDecisionRevision(null);
    } catch (error) {
      if (!alive.current || token !== writeToken.current) return;
      setFormIssue(isRevisionConflict(error) ? "revisionConflict" : "saveFailed");
      setFailedMark({ action: "save" });
    } finally {
      if (alive.current && token === writeToken.current) setMarkBusy(false);
    }
  }

  async function removeMark(id: string) {
    if (blocked) return;
    if (marksRevision === null) {
      setFormIssue("revisionConflict");
      setFailedMark({ action: "delete", id });
      return;
    }
    const requestRevision = marksRevision;
    const token = ++writeToken.current;
    setMarkBusy(true);
    setSavedNotice(false);
    setFormIssue(null);
    setFailedMark(null);
    try {
      const result = await deleteAnnotation(pid, id, requestRevision);
      if (!alive.current || token !== writeToken.current) return;
      setAnnotations(prev => prev.filter(annotation => annotation.id !== result.id));
      setInvalidIds(prev => {
        const next = new Set(prev);
        next.delete(result.id);
        return next;
      });
      setMarksRevision(prev => prev === null || result.revision > prev ? result.revision : prev);
      if (form.id === result.id) {
        setForm(EMPTY_FORM);
        setFormAttempted(false);
      }
      setFormIssue(null);
      setFailedMark(null);
      setSavedNotice(true);
      setDecisionRevision(null);
    } catch (error) {
      if (!alive.current || token !== writeToken.current) return;
      setFormIssue(isRevisionConflict(error) ? "revisionConflict" : "saveFailed");
      setFailedMark({ action: "delete", id });
    } finally {
      if (alive.current && token === writeToken.current) setMarkBusy(false);
    }
  }

  async function reloadMarks() {
    if (blocked) return;
    const token = ++loadToken.current;
    setLoading(true);
    setLoadIssue(null);
    try {
      const result = await listAnnotations(pid);
      if (!alive.current || token !== loadToken.current) return;
      setAnnotations(result.annotations);
      setInvalidIds(new Set(result.invalid_ids));
      setMarksRevision(result.revision);
      setLoadIssue(null);
      setSavedNotice(false);
    } catch (error) {
      if (!alive.current || token !== loadToken.current) return;
      setLoadIssue(isRevisionConflict(error) ? "revisionConflict" : "saveFailed");
    } finally {
      if (alive.current && token === loadToken.current) setLoading(false);
    }
  }

  function retryMark() {
    if (blocked || !failedMark) return;
    if (failedMark.action === "delete") void removeMark(failedMark.id);
    else void submitMark();
  }

  function draftFor(fingerprint: string): DecisionDraft {
    const stored = decisionState.drafts.get(fingerprint);
    if (stored) return stored;
    return initialDraft(decisionState.confirmed.get(fingerprint));
  }

  function updateDraft(fingerprint: string, patch: Partial<DecisionDraft>) {
    setDecisionState(prev => {
      const drafts = new Map(prev.drafts);
      const stored = drafts.get(fingerprint);
      const base: DecisionDraft = stored
        ? stored
        : initialDraft(prev.confirmed.get(fingerprint));
      drafts.set(fingerprint, { ...base, ...patch, dirty: true });
      return { drafts, confirmed: prev.confirmed, issues: prev.issues };
    });
    setSavedNotice(false);
  }

  async function saveDecisionFor(signal: DecisionSignal) {
    if (blocked) return;
    if (snapshot === null || decisionRevision === null) {
      setDecisionState(prev => {
        const issues = new Map(prev.issues);
        issues.set(signal.fingerprint, "revisionConflict");
        return { ...prev, issues };
      });
      return;
    }
    const fingerprint = signal.fingerprint;
    const draft = draftFor(fingerprint);
    const fromRevision = decisionRevision;
    const requestSnapshot = snapshot;
    const remark = draft.remark.trim() === "" ? null : draft.remark;
    const token = ++writeToken.current;
    setDecisionBusy(fingerprint);
    setSavedNotice(false);
    setDecisionState(prev => {
      const issues = new Map(prev.issues);
      issues.delete(fingerprint);
      return { drafts: prev.drafts, confirmed: prev.confirmed, issues };
    });
    try {
      const result = await saveDecision(pid, {
        revision: fromRevision,
        snapshot: requestSnapshot,
        fingerprint,
        decision: draft.decision,
        remark,
      });
      if (!alive.current || token !== writeToken.current) return;
      setDecisionState(prev => {
        const drafts = new Map(prev.drafts);
        const confirmed = new Map(prev.confirmed);
        const issues = new Map(prev.issues);
        const saved: SignalDecision = { decision: result.decision, remark: result.remark };
        confirmed.set(fingerprint, saved);
        drafts.set(fingerprint, {
          decision: saved.decision,
          remark: saved.remark === null ? "" : saved.remark,
          dirty: false,
        });
        issues.delete(fingerprint);
        return { drafts, confirmed, issues };
      });
      setDecisionRevision(current => current === fromRevision ? result.revision : current);
      setMarksRevision(prev => prev === null || result.revision > prev ? result.revision : prev);
    } catch (error) {
      if (!alive.current || token !== writeToken.current) return;
      setDecisionState(prev => {
        const issues = new Map(prev.issues);
        issues.set(fingerprint, isRevisionConflict(error) ? "revisionConflict" : "saveFailed");
        return { drafts: prev.drafts, confirmed: prev.confirmed, issues };
      });
    } finally {
      if (alive.current && token === writeToken.current) setDecisionBusy(null);
    }
  }

  function renderPlan(plan: AnnotationPlan) {
    if (plan.kind === "tempo") {
      return <>
        <span>{t("directorMarksUi.targetTempo")}</span>
        <span className="tabnum">{number.format(plan.target_wpm)}</span>
      </>;
    }
    if (plan.kind === "pause") {
      return <>
        <span>{t("directorMarksUi.pauseMs")}</span>
        <span className="tabnum">{number.format(plan.pause_ms)}</span>
      </>;
    }
    if (plan.kind === "note") {
      return <>
        <span>{t("directorMarksUi.note")}</span>
        <span className="truncate max-w-48">{plan.text}</span>
      </>;
    }
    return <>
      <span>{t("directorMarksUi.referenceBlock")}</span>
      <span className="truncate max-w-48">{label(plan.block_id)}</span>
      {plan.take !== null && <>
        <span>{t("directorMarksUi.referenceTake")}</span>
        <span className="tabnum">{number.format(plan.take)}</span>
      </>}
    </>;
  }

  function annotationProblem(annotation: DirectorAnnotation): MarkIssue | null {
    if (invalidIds.has(annotation.id)) return "rangeChanged";
    const problem = annotationRangeProblem(
      project,
      annotation.chapter,
      annotation.start_id,
      annotation.end_id,
      annotation.plan.kind,
    );
    if (problem !== null) return problem;
    const plan = annotation.plan;
    if (plan.kind === "reference"
        && !project.chapters.some(item => item.blocks.some(block => block.id === plan.block_id))) {
      return "rangeChanged";
    }
    return null;
  }

  return (
    <section aria-labelledby={headingId} className="mt-2 space-y-2 border-t border-[var(--color-border)] pt-2 text-[12px]">
      <h3 id={headingId} className="font-semibold">{t("directorMarksUi.heading")}</h3>
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className={button} disabled={blocked}
          {...named(t("directorMarksUi.addMark"))} onClick={resetForm}>
          {t("directorMarksUi.addMark")}
        </button>
        {savedNotice && <span role="status">{t("directorMarksUi.saved")}</span>}
      </div>

      {loadIssue && <div role="alert" className="flex flex-wrap items-center gap-2 text-[var(--color-warn)]">
        <span>{loadIssue === "revisionConflict" ? problemText.revisionConflict : problemText.saveFailed}</span>
        <button type="button" className={button} disabled={blocked}
          {...named(t("directorMarksUi.reloadMarks"))} onClick={() => void reloadMarks()}>
          {t("directorMarksUi.reloadMarks")}
        </button>
      </div>}

      {displayedProblem && <div role="alert" className="flex flex-wrap items-center gap-2 text-[var(--color-warn)]">
        <span>{problemText[displayedProblem]}</span>
        {failedMark && <>
          <button type="button" className={button} disabled={blocked}
            {...named(t("directorMarksUi.reloadMarks"))} onClick={() => void reloadMarks()}>
            {t("directorMarksUi.reloadMarks")}
          </button>
          <button type="button" className={button} disabled={blocked}
            {...named(t("directorMarksUi.retrySave"))} onClick={retryMark}>
            {t("directorMarksUi.retrySave")}
          </button>
        </>}
      </div>}

      <form className="space-y-2" onSubmit={(event: FormEvent<HTMLFormElement>) => {
        event.preventDefault();
        setFormAttempted(true);
        const problem = currentFormProblem();
        if (problem !== null) {
          setFormIssue(problem);
          return;
        }
        void submitMark();
      }}>
        <div className="flex flex-wrap items-end gap-2">
          <div>
            <label htmlFor={chapterId} className="block text-[11px] text-[var(--color-muted)]">{t("speech.chapter")}</label>
            <select id={chapterId} className={field} aria-label={t("speech.chapter")}
              value={form.chapter} disabled={blocked}
              onChange={event => changeForm({ chapter: event.target.value })}>
              <option value="">{t("speech.chapter")}</option>
              {form.chapter !== "" && chapter === null && <option value={form.chapter}>{t("directorMarksUi.rangeChanged")}</option>}
              {project.chapters.map(item => <option key={item.id} value={item.id}>{item.title || item.id}</option>)}
            </select>
          </div>
          <div>
            <label htmlFor={startId} className="block text-[11px] text-[var(--color-muted)]">{t("directorMarksUi.startBlock")}</label>
            <select id={startId} className={field} aria-label={t("directorMarksUi.startBlock")}
              value={form.start} disabled={blocked}
              onChange={event => changeForm({ start: event.target.value })}>
              <option value="">{t("directorMarksUi.startBlock")}</option>
              {Array.from(staleRangeIds).map(id => <option key={id} value={id}>{label(id)}</option>)}
              {chapterBlocks.map(block => <option key={block.id} value={block.id}>{label(block.id)}</option>)}
            </select>
          </div>
          <div>
            <label htmlFor={endId} className="block text-[11px] text-[var(--color-muted)]">{t("directorMarksUi.endBlock")}</label>
            <select id={endId} className={field} aria-label={t("directorMarksUi.endBlock")}
              value={form.end} disabled={blocked}
              onChange={event => changeForm({ end: event.target.value })}>
              <option value="">{t("directorMarksUi.endBlock")}</option>
              {Array.from(staleRangeIds).map(id => <option key={id} value={id}>{label(id)}</option>)}
              {chapterBlocks.map(block => <option key={block.id} value={block.id}>{label(block.id)}</option>)}
            </select>
          </div>
          <div>
            <label htmlFor={kindId} className="block text-[11px] text-[var(--color-muted)]">{t("directorMarksUi.kind")}</label>
            <select id={kindId} className={field} aria-label={t("directorMarksUi.kind")}
              value={form.kind} disabled={blocked}
              onChange={event => changeForm({ kind: event.target.value as PlanKind })}>
              <option value="tempo">{t("directorMarksUi.targetTempo")}</option>
              <option value="pause">{t("directorMarksUi.pauseMs")}</option>
              <option value="note">{t("directorMarksUi.note")}</option>
              <option value="reference">{t("directorMarksUi.referenceBlock")}</option>
            </select>
          </div>
        </div>

        <div className="flex flex-wrap items-end gap-2">
          {form.kind === "tempo" && <div>
            <label htmlFor={tempoId} className="block text-[11px] text-[var(--color-muted)]">{t("directorMarksUi.targetTempo")}</label>
            <input id={tempoId} className={`${field} w-24 tabnum`} aria-label={t("directorMarksUi.targetTempo")}
              type="number" min={1} max={U32_MAX} step={1} value={form.targetTempo} disabled={blocked}
              onChange={event => changeForm({ targetTempo: event.target.value })} />
          </div>}
          {form.kind === "pause" && <div>
            <label htmlFor={pauseId} className="block text-[11px] text-[var(--color-muted)]">{t("directorMarksUi.pauseMs")}</label>
            <input id={pauseId} className={`${field} w-24 tabnum`} aria-label={t("directorMarksUi.pauseMs")}
              type="number" min={0} max={10000} step={1} value={form.pauseMs} disabled={blocked}
              onChange={event => changeForm({ pauseMs: event.target.value })} />
          </div>}
          {form.kind === "note" && <div className="min-w-56 flex-1">
            <ReviewText id={noteId} label={t("directorMarksUi.note")} value={form.note} disabled={blocked}
              targetKey={noteTarget} onChange={note => changeForm({ note })} />
          </div>}
          {form.kind === "reference" && <>
            <div>
              <label htmlFor={referenceBlockId} className="block text-[11px] text-[var(--color-muted)]">{t("directorMarksUi.referenceBlock")}</label>
              <select id={referenceBlockId} className={field} aria-label={t("directorMarksUi.referenceBlock")}
                value={form.referenceBlock} disabled={blocked}
                onChange={event => changeForm({ referenceBlock: event.target.value })}>
                <option value="">{t("directorMarksUi.referenceBlock")}</option>
                {form.referenceBlock !== "" && !referenceExists
                  && <option value={form.referenceBlock}>{label(form.referenceBlock)}</option>}
                {project.chapters.map(item =>
                  <optgroup key={item.id} label={item.title || item.id}>
                    {item.blocks.map(block =>
                      <option key={block.id} value={block.id}>{label(block.id)}</option>)}
                  </optgroup>)}
              </select>
            </div>
            <div>
              <label htmlFor={referenceTakeId} className="block text-[11px] text-[var(--color-muted)]">{t("directorMarksUi.referenceTake")}</label>
              <input id={referenceTakeId} className={`${field} w-24 tabnum`} aria-label={t("directorMarksUi.referenceTake")}
                type="number" min={0} max={U32_MAX} step={1} value={form.referenceTake} disabled={blocked}
                onChange={event => changeForm({ referenceTake: event.target.value })} />
            </div>
          </>}
          <button type="submit" className={button} disabled={!canSubmit}
            {...named(t("directorMarksUi.saveMark"))}>
            {t("directorMarksUi.saveMark")}
          </button>
        </div>
      </form>

      {annotations.length > 0 && <div className="space-y-1">
        {annotations.map(annotation => {
          const problem = annotationProblem(annotation);
          return <div key={annotation.id} data-annotation-id={annotation.id}
            className="flex flex-wrap items-center gap-2 rounded border border-[var(--color-border)] px-2 py-1">
            <span>{t("directorMarksUi.rangeLabel", {
              start: label(annotation.start_id),
              end: label(annotation.end_id),
            })}</span>
            <span className="flex flex-wrap items-center gap-1 text-[var(--color-muted)]">{renderPlan(annotation.plan)}</span>
            {problem && <span className="text-[var(--color-warn)]">{problemText[problem]}</span>}
            <button type="button" className={button} disabled={blocked}
              {...named(t("directorMarksUi.editMark"))} onClick={() => editMark(annotation)}>
              {t("directorMarksUi.editMark")}
            </button>
            <button type="button" className={button} disabled={blocked}
              {...named(t("directorMarksUi.removeMark"))} onClick={() => void removeMark(annotation.id)}>
              {t("directorMarksUi.removeMark")}
            </button>
          </div>;
        })}
      </div>}

      {decisionSignals.length > 0 && <div className="space-y-2 border-t border-[var(--color-border)] pt-2">
        {decisionStale && <p role="status" className="text-[var(--color-warn)]">{t("directorMarksUi.revisionConflict")}</p>}
        {decisionSignals.map(signal => {
          const fingerprint = signal.fingerprint;
          const encoded = encodeURIComponent(fingerprint);
          const decisionId = `${baseId}-decision-${encoded}`;
          const remarkId = `${baseId}-remark-${encoded}`;
          const signalLabelId = `${baseId}-signal-${encoded}`;
          const draft = draftFor(fingerprint);
          const confirmed = decisionState.confirmed.get(fingerprint);
          const issue = decisionState.issues.get(fingerprint);
          const isSaved = decisionBusy !== fingerprint && !issue && confirmed !== undefined
            && sameDecision(draft, confirmed);
          const disabledForSignal = decisionBusy === fingerprint;
          return <div key={fingerprint} role="group" aria-labelledby={signalLabelId}
            data-fingerprint={fingerprint} className="space-y-1 rounded border border-[var(--color-border)] p-2">
            <div className="flex flex-wrap items-center gap-2">
              <span id={signalLabelId} className="font-semibold">{label(signal.id)}</span>
              <span className="tabnum text-[var(--color-muted)]">{percent.format(signal.delta_pct / 100)}</span>
            </div>
            <div className="flex flex-wrap items-end gap-2">
              <div>
                <label htmlFor={decisionId} className="block text-[11px] text-[var(--color-muted)]">{t("directorMarksUi.decision")}</label>
                <select id={decisionId} className={field} aria-label={t("directorMarksUi.decision")}
                  value={draft.decision} disabled={disabledForSignal}
                  onChange={event => updateDraft(fingerprint, {
                    decision: event.target.value as ListenerDecision,
                  })}>
                  <option value="accept">{choiceText.accept}</option>
                  <option value="fix">{choiceText.fix}</option>
                  <option value="dismiss">{choiceText.dismiss}</option>
                </select>
              </div>
              <div className="min-w-48 flex-1">
                <ReviewText id={remarkId} label={t("directorMarksUi.remark")} value={draft.remark} disabled={disabledForSignal}
                  targetKey={JSON.stringify([pid, snapshot, revision, fingerprint, textOf(signal.id)])}
                  onChange={remark => updateDraft(fingerprint, { remark })} />
              </div>
              <button type="button" className={button} disabled={blocked || decisionRevision === null}
                {...named(t("directorMarksUi.saveDecision"))}
                onClick={() => void saveDecisionFor(signal)}>
                {t("directorMarksUi.saveDecision")}
              </button>
              {isSaved && <span role="status">{t("directorMarksUi.saved")}</span>}
            </div>
            {issue && <div role="alert" className="flex flex-wrap items-center gap-2 text-[var(--color-warn)]">
              <span>{problemText[issue]}</span>
              <button type="button" className={button} disabled={blocked}
                {...named(t("directorMarksUi.reloadMarks"))} onClick={() => void reloadMarks()}>
                {t("directorMarksUi.reloadMarks")}
              </button>
              <button type="button" className={button} disabled={blocked || decisionRevision === null}
                {...named(t("directorMarksUi.retrySave"))}
                onClick={() => void saveDecisionFor(signal)}>
                {t("directorMarksUi.retrySave")}
              </button>
            </div>}
          </div>;
        })}
      </div>}
    </section>
  );
}
