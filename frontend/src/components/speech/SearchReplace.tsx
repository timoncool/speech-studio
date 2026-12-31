import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ChevronDown, ChevronUp, Replace, X } from "lucide-react";
import type { Block } from "../../lib/speech";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import ConfirmDialog from "../ConfirmDialog";

type Found = { re: RegExp | null; error: string | null };
type Preview = {
  blocks: Block[];
  re: RegExp;
  replace: string;
  edits: { id: string; before: string; after: string }[];
};

function example(before: string, after: string) {
  let start = 0;
  while (start < before.length && before[start] === after[start]) start++;
  const excerpt = (value: string) => {
    const left = Math.max(0, start - 20);
    const right = start + 45;
    return (left ? "…" : "") + value.slice(left, right) + (right < value.length ? "…" : "");
  };
  return `${JSON.stringify(excerpt(before))} → ${JSON.stringify(excerpt(after))}`;
}

function compile(find: string, regex: boolean, cased: boolean): Found {
  if (!find) return { re: null, error: null };
  try {
    const source = regex ? find : find.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    return { re: new RegExp(source, cased ? "gu" : "giu"), error: null };
  } catch (e) {
    return { re: null, error: e instanceof Error ? e.message : String(e) };
  }
}

/** Find and replace over the project's blocks; with a regex, $1 in the replacement inserts a group. Replaced blocks go stale by themselves. */
export default function SearchReplace({ blocks, onReplace, onJump, onFound, onClose }: {
  blocks: Block[];
  onReplace: (changes: Record<string, string>) => void;
  onJump: (id: string) => void;
  /** What the blocks highlight: the pattern and the block the last jump went to. */
  onFound: (re: RegExp | null, current: string | null) => void;
  onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const [preview, setPreview] = useState<Preview | null>(null);
  const applied = useRef(false);
  useEscapeLayer(onClose, !preview, false);
  const [find, setFind] = useState("");
  const [replace, setReplace] = useState("");
  const [regex, setRegex] = useState(false);
  const [cased, setCased] = useState(false);
  const [at, setAt] = useState(0);
  const { re, error } = useMemo(() => compile(find, regex, cased), [find, regex, cased]);
  const { hits, matchedBlocks, emptyMatches } = useMemo(() => {
    const hits: { block: Block; index: number; length: number }[] = [];
    const matchedBlocks = new Map<Block, number>();
    const emptyMatches = new Set<Block>();
    if (re) {
      for (const block of blocks) {
        for (const match of block.text.matchAll(re)) {
          if (!match[0].length) {
            emptyMatches.add(block);
            continue;
          }
          if (!matchedBlocks.has(block)) matchedBlocks.set(block, hits.length);
          hits.push({ block, index: match.index, length: match[0].length });
        }
      }
    }
    return { hits, matchedBlocks, emptyMatches };
  }, [blocks, re]);
  const position = Math.min(at, hits.length - 1);
  const hit = hits[position];
  const current = hit ? hit.block.id : null;
  const number = new Intl.NumberFormat(i18n.language);
  if (preview && (preview.re !== re || preview.replace !== replace ||
    preview.blocks.length !== blocks.length || preview.blocks.some((block, index) =>
      block.id !== blocks[index].id || block.text !== blocks[index].text))) {
    setPreview(null);
  }
  useEffect(() => onFound(re, current), [re, current, onFound]);
  const jump = (dir: 1 | -1) => {
    if (!hits.length) return;
    const next = (position + dir + hits.length) % hits.length;
    setAt(next);
    onJump(hits[next].block.id);
  };
  // Sticky matching keeps lookbehind and replacement groups in the original block context.
  const single = re && new RegExp(re.source, re.flags.replace("g", "y"));
  const substitute = (match: typeof hit) => {
    if (!single) throw new Error(t("search.badRegex"));
    single.lastIndex = match.index;
    return match.block.text.replace(single, replace);
  };
  const replacement = hit ? substitute(hit) : null;
  const previewAll = () => {
    if (!re || !hits.length) return;
    const edits: Preview["edits"] = [];
    for (const [block, first] of matchedBlocks) {
      const before = block.text;
      // Empty matches are not searchable, even when the same pattern also finds text.
      let after = "";
      if (emptyMatches.has(block)) {
        let end = 0;
        for (let i = first; hits[i]?.block === block; i++) {
          const changed = substitute(hits[i]);
          const nextEnd = hits[i].index + hits[i].length;
          after += changed.slice(end, changed.length - (before.length - nextEnd));
          end = nextEnd;
        }
        after += before.slice(end);
      } else {
        after = before.replace(re, replace);
      }
      if (before !== after) edits.push({ id: block.id, before, after });
    }
    applied.current = false;
    setPreview({ blocks, re, replace, edits });
  };
  const field = "bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none";
  const toggle = (on: boolean) => `px-1.5 py-1 rounded-md border text-[11px] mono ${on ? "border-[var(--color-accent)] text-[var(--color-accent)]" : "border-[var(--color-border)] text-[var(--color-muted)]"}`;
  return (
    <div role="search" className="flex flex-wrap items-center gap-2 px-5 py-2 border-b border-[var(--color-border)] bg-[var(--color-surface)]/80">
      <input autoFocus value={find} onChange={(e) => { setFind(e.target.value); setAt(0); }} onKeyDown={(e) => { if (e.key === "Enter") jump(e.shiftKey ? -1 : 1); }}
        placeholder={t("search.find")} aria-label={t("search.find")} className={`${field} w-56`} />
      <button onClick={() => { setRegex(!regex); setAt(0); }} aria-pressed={regex} className={toggle(regex)} {...named(t("search.regex"))}>.*</button>
      <button onClick={() => { setCased(!cased); setAt(0); }} aria-pressed={cased} className={toggle(cased)} {...named(t("search.case"))}>Aa</button>
      <input value={replace} onChange={(e) => setReplace(e.target.value)} placeholder={t("search.replace")} aria-label={t("search.replace")} className={`${field} w-56`} />
      <button onClick={() => jump(-1)} disabled={!hits.length} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("search.prev"))}><ChevronUp size={14} /></button>
      <button onClick={() => jump(1)} disabled={!hits.length} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("search.next"))}><ChevronDown size={14} /></button>
      <button onClick={() => { if (hit && replacement !== null) onReplace({ [hit.block.id]: replacement }); }}
        disabled={!hit || replacement === hit.block.text} className="inline-flex items-center gap-1 px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] hover:border-[var(--color-accent)] disabled:opacity-30"><Replace size={12} />{t("search.replaceHere")}</button>
      <button onClick={previewAll} disabled={!hits.length} className="inline-flex items-center gap-1 px-2 py-1 rounded-md bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[11px] disabled:opacity-30">{t("search.replaceAll")}</button>
      <span role="status" className={`text-[11px] tabnum ${error ? "text-[var(--color-warn)]" : "text-[var(--color-muted)]"}`}>
        {error ? t("search.badRegex") : find ? t("search.count", { n: number.format(hits.length), blocks: number.format(matchedBlocks.size) }) : ""}
        {hit && <> · {number.format(position + 1)} / {number.format(hits.length)}</>}
      </span>
      <button onClick={onClose} className="ml-auto p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={14} /></button>
      {hit && <div className="basis-full min-w-0 max-h-16 overflow-auto break-words whitespace-pre-wrap text-[12px]">
        {hit.block.text.slice(Math.max(0, hit.index - 32), hit.index)}
        <mark className="bg-[var(--color-accent)] text-[var(--color-on-accent)]">{hit.block.text.slice(hit.index, hit.index + hit.length)}</mark>
        {hit.block.text.slice(hit.index + hit.length, hit.index + hit.length + 32)}
      </div>}
      {preview && <ConfirmDialog danger
        title={t("uxfind.preview", { n: number.format(preview.edits.length) })}
        message={preview.edits.length ? preview.edits.slice(0, 3).map(({ before, after }) => example(before, after)).join(" · ") : t("uxfind.unchanged")}
        disabled={!preview.edits.length}
        confirmLabel={t("uxfind.apply")}
        onCancel={() => setPreview(null)}
        onConfirm={() => {
          if (applied.current) return;
          applied.current = true;
          setPreview(null);
          onReplace(Object.fromEntries(preview.edits.map(({ id, after }) => [id, after])));
        }} />}
    </div>
  );
}
