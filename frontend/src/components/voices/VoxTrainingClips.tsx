import { useCallback, useEffect, useRef, useState } from "react";
import FieldDictation from "../FieldDictation";
import { useTranslation } from "react-i18next";
import { ArrowDownUp, FileAudio, Pause, Play, RotateCcw, Trash2 } from "lucide-react";
import { named } from "../../lib/a11y";
import { checkVoxClips, hasWaveHeader, newVoxClip, pairVoxClips, voxClipIssue, type VoxClip, type VoxTrainingBatch } from "../../lib/voxTrainingClips";

const pageSize = 8;
const button = "inline-flex min-h-9 max-w-full items-center justify-center gap-1.5 rounded-lg border border-[var(--color-border)] px-2.5 py-1 hover:border-[var(--color-accent)] disabled:opacity-40 focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]";
const check = "size-4 shrink-0 accent-[var(--color-accent)]";

type Props = {
  onSubmit: (batch: VoxTrainingBatch) => Promise<void>;
  disabled?: boolean;
  onDirtyChange?: (dirty: boolean) => void;
};

// Reads belong to the file, not the current page or the lifetime of its text field.
function ClipReader({ row, patch }: { row: VoxClip; patch: (id: string, changes: Partial<VoxClip>) => void }) {
  const { id, file, kind, transcript } = row;
  useEffect(() => {
    if (!transcript) return;
    let active = true;
    transcript.arrayBuffer()
      .then(bytes => new TextDecoder("utf-8", { fatal: true }).decode(bytes))
      .then(original => {
        if (active) patch(id, { original });
      }, () => { if (active) patch(id, { textError: true }); });
    return () => { active = false; };
  }, [id, transcript, patch]);

  useEffect(() => {
    if (kind !== "wav") return;
    let active = true;
    let url: string | undefined;
    let probe: HTMLAudioElement | undefined;
    const release = () => {
      if (probe) {
        probe.onloadedmetadata = null;
        probe.onerror = null;
        probe = undefined;
      }
      if (url) {
        URL.revokeObjectURL(url);
        url = undefined;
      }
    };
    hasWaveHeader(file).then(valid => {
      if (!active) return;
      if (!valid) { patch(id, { audio: "invalid" }); return; }
      const audio = new Audio();
      probe = audio;
      audio.preload = "metadata";
      audio.onloadedmetadata = () => {
        if (active && Number.isFinite(audio.duration) && audio.duration > 0) patch(id, { seconds: audio.duration });
        release();
      };
      audio.onerror = () => {
        if (active) patch(id, { audio: "invalid" });
        release();
      };
      url = URL.createObjectURL(file);
      patch(id, { audio: "checked" });
      audio.src = url;
    }).catch(() => {
      release();
      if (active) patch(id, { audio: "invalid" });
    });
    return () => { active = false; release(); };
  }, [id, kind, file, patch]);
  return null;
}

function ClipTranscript({ row, onChange, disabled }: { row: VoxClip; onChange: (text: string) => void; disabled: boolean }) {
  const { t } = useTranslation();
  const area = useRef<HTMLTextAreaElement>(null);
  const value = row.edit ?? row.original ?? "";
  const { transcript } = row;
  const targetKey = JSON.stringify([row.id, transcript?.name, transcript?.size, transcript?.lastModified,
    row.original, row.textError]);
  return <>
    <div className="dictation-field">
      <textarea ref={area} rows={2} value={value} aria-label={t("voxclips.text", { name: row.file.name })}
        placeholder={t("voxclips.placeholder")} onChange={event => onChange(event.target.value)}
        className="block w-full rounded-lg bg-[var(--color-surface-2)] p-2 focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]" />
      <FieldDictation area={area} value={value} onChange={onChange} targetKey={targetKey}
        clipFilename={row.file.name} disabled={disabled} inset />
    </div>
  </>;
}

export default function VoxTrainingClips({ onSubmit, disabled = false, onDirtyChange }: Props) {
  const { t, i18n } = useTranslation();
  const [rows, setRows] = useState<VoxClip[]>([]);
  const [consent, setConsent] = useState(false);
  const [review, setReview] = useState<Set<string> | null>(null);
  const [reverse, setReverse] = useState(false);
  const [page, setPage] = useState(0);
  const [discarding, setDiscarding] = useState(false);
  const [transfer, setTransfer] = useState<"sending" | "sent" | "failed" | null>(null);
  const [playing, setPlaying] = useState<string | null>(null);
  const [playError, setPlayError] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const player = useRef<{ audio: HTMLAudioElement; url: string } | null>(null);
  const sending = useRef(false);
  const mounted = useRef(false);
  const busy = disabled || transfer === "sending";
  const dirty = rows.length > 0;
  useEffect(() => { onDirtyChange?.(dirty); }, [dirty, onDirtyChange]);

  const releasePlayer = useCallback(() => {
    const current = player.current;
    if (!current) return;
    player.current = null;
    current.audio.onended = null;
    current.audio.onerror = null;
    current.audio.pause();
    URL.revokeObjectURL(current.url);
  }, []);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; releasePlayer(); };
  }, [releasePlayer]);

  const stop = () => {
    releasePlayer();
    setPlaying(null);
  };
  const play = async (row: VoxClip) => {
    stop();
    setPlayError(null);
    if (playing === row.id) return;
    const audio = new Audio();
    const fail = () => {
      if (player.current?.audio !== audio) return;
      stop();
      setPlayError(row.id);
    };
    let url: string;
    try {
      url = URL.createObjectURL(row.file);
    } catch {
      setPlayError(row.id);
      return;
    }
    player.current = { audio, url };
    try {
      audio.onended = () => { if (player.current?.audio === audio) stop(); };
      audio.onerror = fail;
      audio.src = url;
      setPlaying(row.id);
      await audio.play();
    } catch {
      fail();
    }
  };

  const patch = useCallback((id: string, changes: Partial<VoxClip>) => {
    setRows(current => current.map(row => row.id === id ? { ...row, ...changes } : row));
  }, []);
  const changed = () => {
    setConsent(false);
    setDiscarding(false);
    setTransfer(null);
  };
  const edit = (id: string, changes: Partial<VoxClip>) => {
    if (busy || sending.current) return;
    changed();
    if (changes.excluded && playing === id) stop();
    patch(id, changes);
  };
  const add = (files: FileList | null) => {
    if (!files?.length || busy || sending.current) return;
    const additions = Array.from(files, newVoxClip);
    changed();
    setRows(current => pairVoxClips([...current, ...additions]));
    stop();
    setReview(null);
    setPage(reverse ? 0 : Math.floor(rows.length / pageSize));
  };
  const clear = () => {
    stop();
    changed();
    setPlayError(null);
    setRows([]);
    setPage(0);
    setReview(null);
  };

  const { included, incomplete, excluded, reason, batch } = checkVoxClips(rows, consent);
  const submit = async () => {
    if (!batch || busy || sending.current) return;
    sending.current = true;
    stop();
    setTransfer("sending");
    try {
      await onSubmit(batch);
      if (mounted.current) { clear(); setTransfer("sent"); }
    } catch {
      if (mounted.current) setTransfer("failed");
    } finally {
      sending.current = false;
    }
  };
  const format = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 2 });
  const number = (n: number) => format.format(n);
  const duration = (seconds?: number) => seconds === undefined ? t("voxclips.unknown") : t("voxclips.seconds", { n: number(seconds) });
  const total = included.every(row => row.seconds !== undefined) ? included.reduce((sum, row) => sum + row.seconds!, 0) : undefined;
  // Keep the review list stable while a user types the first word of a missing line.
  const filtered = review ? rows.filter(row => review.has(row.id)) : rows;
  const pages = Math.ceil(filtered.length / pageSize);
  const current = Math.max(0, Math.min(page, pages - 1));
  const visible = (reverse ? [...filtered].reverse() : filtered).slice(current * pageSize, (current + 1) * pageSize);
  const navigate = (to: number) => { stop(); setPage(to); };

  return (
    <fieldset disabled={busy} aria-busy={busy} className="min-w-0 space-y-3 text-[12px] text-[var(--color-text)] [overflow-wrap:anywhere]">
      <legend className="font-semibold text-[14px]">{t("voxclips.title")}</legend>
      {rows.map(row => <ClipReader key={row.id} row={row} patch={patch} />)}
      <div className="rounded-xl border border-dashed border-[var(--color-border)] bg-[var(--color-surface)] p-3 text-center space-y-2"
        onDragOver={event => event.preventDefault()}
        onDrop={event => { event.preventDefault(); add(event.dataTransfer.files); }}>
        <p className="text-[var(--color-muted)]">{t("voxclips.drop")}</p>
        <button type="button" className={button} onClick={() => input.current?.click()}><FileAudio size={15} />{t("voxclips.add")}</button>
        <input type="file" ref={input} multiple accept=".wav,.txt" className="hidden" aria-label={t("voxclips.add")}
          onChange={event => { add(event.target.files); event.target.value = ""; }} />
      </div>
      {dirty && <>
        <p role="status" className="tabnum font-medium">{t("voxclips.counts", {
          included: number(included.length), incomplete: number(incomplete.length), excluded: number(excluded),
        })} · {duration(total)}</p>
        <div className="flex flex-wrap gap-2 items-center">
          <label className="inline-flex min-h-9 gap-2 items-center">
            <input type="checkbox" className={check} checked={!!review} disabled={!review && !incomplete.length}
              onChange={event => { navigate(0); setReview(event.target.checked ? new Set(incomplete.map(row => row.id)) : null); }} />
            {t("voxclips.filter")}
          </label>
          <button type="button" className={button} onClick={() => { navigate(0); setReverse(!reverse); }}>
            <ArrowDownUp size={14} />{reverse ? t("voxclips.oldest") : t("voxclips.newest")}
          </button>
        </div>
        <ul aria-label={t("voxclips.title")} className="space-y-2">
          {visible.map(row => {
            const issue = voxClipIssue(row);
            const name = row.file.name;
            const listening = playing === row.id;
            return (
              <li key={row.id} className="rounded-xl border border-[var(--color-border)] bg-[var(--color-surface)] p-2.5 space-y-2">
                <div className="flex flex-wrap items-center gap-2">
                  {row.kind === "wav" && <button type="button" className={button} onClick={() => play(row)}
                    disabled={row.audio !== "checked"} {...named(listening ? t("voxclips.stop", { name }) : t("voxclips.play", { name }))}>
                    {listening ? <Pause size={14} /> : <Play size={14} />}
                  </button>}
                  <span className="min-w-0 grow basis-32 font-semibold">{name}</span>
                  {row.kind === "wav" && <span className="tabnum text-[var(--color-muted)]">{duration(row.seconds)}</span>}
                  <button type="button" className={button} onClick={() => edit(row.id, { excluded: !row.excluded })}>
                    {row.excluded ? t("voxclips.include") : t("voxclips.exclude")}
                  </button>
                </div>
                {row.kind === "wav" && !row.excluded && <>
                  <ClipTranscript row={row} disabled={busy} onChange={value => edit(row.id, { edit: value })} />
                  {row.edit !== undefined && <button type="button" className={button} onClick={() => edit(row.id, { edit: undefined })}>
                    <RotateCcw size={13} />{t("voxclips.restore")}
                  </button>}
                </>}
                {row.excluded ? <p className="text-[var(--color-muted)]">{t("voxclips.excluded")}</p> :
                  issue && <p className="text-[var(--color-warn)]">{t(`voxclips.${issue}`)}</p>}
                {playError === row.id && <p role="alert" className="text-[var(--color-warn)]">{t("voxclips.playError")}</p>}
              </li>
            );
          })}
        </ul>
        {pages > 1 && <div className="flex flex-wrap items-center gap-2">
          <button type="button" className={button} disabled={!current} onClick={() => navigate(current - 1)}>{t("voxclips.prev")}</button>
          <span className="tabnum">{t("voxclips.page", { page: number(current + 1), pages: number(pages) })}</span>
          <button type="button" className={button} disabled={current + 1 === pages} onClick={() => navigate(current + 1)}>{t("voxclips.next")}</button>
        </div>}
        <label className="flex gap-2 items-start py-1">
          <input type="checkbox" className={check} checked={consent} disabled={!!incomplete.length || !included.length}
            onChange={event => setConsent(event.target.checked)} />
          {t("voxclips.consent")}
        </label>
      </>}
      {reason && <p className="text-[var(--color-muted)]">{t(`voxclips.${reason}`)}</p>}
      {transfer && <p role={transfer === "failed" ? "alert" : "status"} className={transfer === "failed" ? "text-[var(--color-warn)]" : "text-[var(--color-accent)]"}>{t(`voxclips.${transfer}`)}</p>}
      <div className="flex flex-wrap gap-2">
        <button type="button" disabled={busy || !batch || discarding} onClick={submit}
          className={`${button} bg-[var(--color-accent)] text-[var(--color-on-accent)] font-semibold`}>{t("voxclips.submit")}</button>
        {dirty && !discarding && <button type="button" className={button} onClick={() => setDiscarding(true)}>
          <Trash2 size={14} />{t("voxclips.discard")}
        </button>}
        {discarding && <>
          <button type="button" className={button} onClick={() => setDiscarding(false)}>{t("common.cancel")}</button>
          <button type="button" className={`${button} text-[var(--color-warn)]`} onClick={clear}>{t("voxclips.confirm")}</button>
        </>}
      </div>
    </fieldset>
  );
}
