import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { projectRev, snapshotRev } from "./api";
import { openEditor, publicText, type EditProposal } from "./editorBridge";
import { spliceChars, type Block, type SpeechProject } from "./speech";

type Change = EditProposal["edits"][number];
type Group = {
  chapterId: string; block: Block; previous?: Block; next?: Block;
  changes: (Change & { index: number })[];
};
type Pending = { plan: EditProposal; project: SpeechProject; groups: Group[] };
type Options = {
  pid: string;
  project: SpeechProject | null;
  ready: () => boolean;
  canAssign: (id: string) => boolean;
  edit: (change: (draft: SpeechProject) => SpeechProject, separate: boolean) => void;
  flushStrict: () => Promise<void>;
};

function exact(value: unknown, keys: string[]) {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
}

function literal(value: unknown): value is string {
  return typeof value === "string" && !/\p{Surrogate}/u.test(value) && publicText(value) === value;
}

function check(project: SpeechProject, plan: EditProposal, canAssign: Options["canAssign"]) {
  const invalid = new Error("invalid_edit_proposal");
  const groups = new Map<string, Group>();
  const ids = new Set(plan.edits.map(change => change?.block_id));
  for (const chapter of project.chapters) {
    for (const [index, block] of chapter.blocks.entries()) {
      if (!ids.has(block.id)) continue;
      if (groups.has(block.id) || block.hidden || block.review === "approved" || block.pinned != null
        || !canAssign(block.id) || !literal(block.text)
        || project.chapters.filter(item => item.id === chapter.id).length !== 1) throw invalid;
      groups.set(block.id, { chapterId: chapter.id, block, previous: chapter.blocks[index - 1], next: chapter.blocks[index + 1], changes: [] });
    }
  }
  for (const [index, change] of plan.edits.entries()) {
    if (!exact(change, ["chapter_id", "block_id", "start", "end", "before", "after"])) throw invalid;
    const { chapter_id, block_id, start, end, before, after } = change;
    const group = groups.get(block_id);
    if (!group || !literal(chapter_id) || !chapter_id.trim() || !literal(block_id) || !block_id.trim()
      || group.chapterId !== chapter_id
      || !Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start < 0 || start >= end
      || !literal(before) || !literal(after) || before === after) throw invalid;
    group.changes.push({ ...change, index });
  }
  for (const { block, changes } of groups.values()) {
    const source = Array.from(block.text);
    let limit = source.length;
    for (const change of changes.sort((a, b) => b.start - a.start)) {
      if (change.end > limit || source.slice(change.start, change.end).join("") !== change.before) throw invalid;
      limit = change.start;
    }
  }
  return [...groups.values()];
}

export function replacements(groups: Group[], excluded: ReadonlySet<number>) {
  const result = new Map<string, string>();
  for (const { block, changes } of groups) {
    let text = block.text;
    for (const { start, end, after, index } of changes) {
      if (!excluded.has(index)) text = spliceChars(text, start, end, after);
    }
    if (text !== block.text) result.set(block.id, text);
  }
  return result;
}

export function useEditProposal({ pid, project, ready, canAssign, edit, flushStrict }: Options) {
  const token = useMemo(() => crypto.randomUUID(), [pid]);
  const used = useRef(new Set<string>());
  const active = useRef<Pending | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  useLayoutEffect(() => () => { active.current = null; }, [token]);
  if (pending && pending.plan.editor_token !== token) setPending(null);

  function coordinates() {
    const revision = snapshotRev(project);
    if (!project || !ready() || revision === undefined || !Number.isSafeInteger(revision)
      || revision < 0 || projectRev(pid) !== revision) return null;
    return { editor_token: token, base_rev: revision };
  }

  function matches(plan: EditProposal) {
    const editor = openEditor();
    return editor?.pid === pid && editor.kind === "speech" && editor.proposeEdits === proposeEdits
      && plan.editor_token === token && coordinates()?.base_rev === plan.base_rev && Number.isSafeInteger(plan.base_rev);
  }

  function proposeEdits(plan: EditProposal) {
    if (!project || active.current || !exact(plan, ["plan_id", "editor_token", "base_rev", "edits"])
      || !literal(plan.plan_id) || !plan.plan_id.trim() || used.current.has(plan.plan_id)
      || !Array.isArray(plan.edits) || !plan.edits.length || !matches(plan)) throw new Error("edit_proposal_unavailable");
    const copy = structuredClone(plan);
    const groups = check(project, copy, canAssign);
    used.current.add(copy.plan_id);
    active.current = { plan: copy, project, groups };
    setPending(active.current);
    return { plan_id: copy.plan_id, status: "pending" as const, count: copy.edits.length };
  }

  function current() {
    return !!pending && active.current === pending && project === pending.project && matches(pending.plan);
  }

  function close() {
    if (active.current === pending) active.current = null;
    setPending(value => value === pending ? null : value);
  }

  async function apply(excluded: ReadonlySet<number>) {
    if (!pending || !current()) throw new Error("stale_edit_proposal");
    const changes = replacements(check(pending.project, pending.plan, canAssign), excluded);
    if (!changes.size) throw new Error("empty_edit_proposal");
    active.current = null;
    edit(draft => {
      for (const chapter of draft.chapters) for (const block of chapter.blocks) {
        const text = changes.get(block.id);
        if (text !== undefined) block.text = text;
      }
      return draft;
    }, true);
    await flushStrict();
    close();
  }

  const dialog = pending && pending.plan.editor_token === token ? {
    pid, ...pending, current, close, apply,
  } : null;
  return { coordinates, proposeEdits, dialog };
}

export type ProposalDialog = NonNullable<ReturnType<typeof useEditProposal>["dialog"]>;
