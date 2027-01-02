import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { FileJson, Loader2, Pause, Play, SquarePen, X } from "lucide-react";
import { speechApi, type RecipeBlock, type Render } from "../../lib/speech";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { LAYER_OPENED, useEscapeLayer } from "../../lib/escape";
import { initialPlayback, RenderTransport } from "../../lib/renderPlayback";
import RenderPlayback, { playbackTime } from "./RenderPlayback";
import RenderCompare from "./RenderCompare";
import { renderKey as key } from "../../lib/renderCompare";
import FileActions from "./FileActions";

function RecipeDialog({ render, onClose }: { render: Render; onClose: () => void }) {
  const { t } = useTranslation();
  const [blocks, setBlocks] = useState<RecipeBlock[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEscapeLayer(onClose);
  useEffect(() => {
    if (!render.recipe) return;
    fetch(speechApi.exportUrl(render.pid, render.recipe))
      .then((r) => { if (!r.ok) throw new Error(`${r.status} ${r.statusText}`); return r.json() as Promise<{ blocks: RecipeBlock[] }>; })
      .then((r) => setBlocks(r.blocks), (e: unknown) => setError(errorText(e)));
  }, [render]);
  return (
    <div className="fixed inset-0 z-[60] grid place-items-center bg-[var(--scrim)] p-4" onClick={onClose}>
      <div role="dialog" aria-modal="true" aria-label={t("renders.recipe")} onClick={(e) => e.stopPropagation()}
        className="w-[min(94vw,760px)] max-h-[86vh] flex flex-col rounded-xl glass-panel anim-pop overflow-hidden">
        <div className="flex items-center gap-2 px-4 py-3 border-b border-[var(--color-border)]">
          <h2 className="font-semibold truncate">{t("renders.recipeOf", { file: render.file })}</h2>
          <button onClick={onClose} className="ml-auto p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={16} /></button>
        </div>
        <div className="flex-1 min-h-0 overflow-auto px-4 py-3">
          {error && <p role="alert" className="text-[12px] text-[var(--color-warn)]">{error}</p>}
          {!blocks && !error && <Loader2 size={16} className="animate-spin text-[var(--color-muted)]" />}
          {blocks && (
            <table className="w-full text-[12px]">
              <thead className="text-left text-[var(--color-muted)]">
                <tr><th className="py-1 pr-2 font-medium">{t("renders.block")}</th><th className="py-1 pr-2 font-medium">{t("renders.take")}</th><th className="py-1 pr-2 font-medium">{t("renders.engine")}</th><th className="py-1 pr-2 font-medium">{t("renders.voice")}</th><th className="py-1 font-medium">{t("renders.seed")}</th></tr>
              </thead>
              <tbody>
                {blocks.map((b) => (
                  <tr key={b.block} className="border-t border-[var(--color-border)] align-top">
                    <td className="py-1.5 pr-2"><span className="block text-[11px] text-[var(--color-muted)]">{b.speaker}</span><span className="line-clamp-2">{b.text}</span></td>
                    <td className="py-1.5 pr-2 tabnum">#{b.take}</td>
                    <td className="py-1.5 pr-2 whitespace-nowrap">{b.engine}</td>
                    <td className="py-1.5 pr-2">{b.voice || t("renders.baseVoice")}</td>
                    <td className="py-1.5 tabnum">{b.seed}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      </div>
    </div>
  );
}

/** Every audio file built for any project, newest first: listen, save, show in the folder, see how it was made. */
export default function RenderLibrary({ find, onOpen }: { find: string; onOpen: (pid: string) => void }) {
  const { t, i18n } = useTranslation();
  const [renders, setRenders] = useState<Render[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [state, setState] = useState(initialPlayback);
  const [recipe, setRecipe] = useState<Render | null>(null);
  const [refresh, setRefresh] = useState(0);
  const [comparing, setComparing] = useState(false);
  const [durations, setDurations] = useState(new Map<Render, number>());
  const { source, duration: loadedDuration } = state;
  useEffect(() => {
    if (comparing || !source) return;
    if (state.failure === "changed" || state.failure === "missing") {
      setDurations(previous => {
        const next = new Map(previous);
        next.delete(source);
        return next;
      });
    } else if (loadedDuration) {
      setDurations(previous => new Map(previous).set(source, loadedDuration));
    }
  }, [comparing, source, loadedDuration, state.failure]);
  const returnTo = useRef<string | null>(null);
  const list = useRef<HTMLUListElement>(null);
  const entry = useRef<HTMLButtonElement>(null);
  const [transport] = useState(() => new RenderTransport(setState, () => setRefresh(n => n + 1)));
  useEffect(() => {
    let current = true;
    speechApi.renders().then(({ renders }) => {
      if (current) {
        setDurations(new Map());
        setRenders(renders);
      }
    }, (e: unknown) => { if (current) setError(errorText(e)); });
    return () => { current = false; };
  }, [refresh]);
  useLayoutEffect(() => {
    window.addEventListener(LAYER_OPENED, transport.pause);
    window.addEventListener("pagehide", transport.stop);
    return () => {
      window.removeEventListener(LAYER_OPENED, transport.pause);
      window.removeEventListener("pagehide", transport.stop);
      transport.stop();
    };
  }, [transport]);
  const words = find.trim().toLowerCase();
  const shown = renders?.filter((r) => !words || `${r.file} ${r.project}`.toLowerCase().includes(words));
  const active = state.source && shown?.find(r => state.source && key(r) === key(state.source));
  useLayoutEffect(() => {
    if (comparing) return;
    if (state.source && !active && !state.failure) transport.stop();
    if (returnTo.current !== null) {
      const index = shown?.findIndex(r => key(r) === returnTo.current);
      const button = index !== undefined && list.current?.children[index]?.querySelector("button");
      (button || entry.current)?.focus();
      returnTo.current = null;
    }
  }, [active, state.source, state.failure, transport, comparing, shown]);
  const when = (s: number) => new Date(s * 1000).toLocaleString(i18n.language, { dateStyle: "medium", timeStyle: "short" });
  if (comparing && shown) return <RenderCompare files={shown} state={state} transport={transport}
    error={error} onClose={file => {
      returnTo.current = file ? key(file) : "";
      transport.stop();
      setComparing(false);
    }} />;
  const canCompare = shown && new Set(shown.map(key)).size >= 2;
  return (
    <div className="space-y-1.5">
      {shown && shown.length > 0 && <button ref={entry} aria-disabled={!canCompare}
        className="rounded-lg border border-[var(--color-border)] px-3 py-2 text-xs aria-disabled:opacity-60"
        onClick={() => {
          if (!canCompare) return;
          transport.stop();
          setComparing(true);
        }}>{t("rendercompare.title")}{!canCompare && <span className="block">{t("rendercompare.need")}</span>}</button>}
      {error && <p role="alert" className="text-[12px] text-[var(--color-warn)]">{error}</p>}
      {state.storageError && <p role="alert" className="text-xs text-[var(--color-warn)]">{t("renderplay.storage")}</p>}
      {state.failure && !active && <p role="alert" className="text-xs text-[var(--color-warn)] break-all">{state.source?.file} · {t(`renderplay.${state.failure}`)}</p>}
      {renders === null && !error && <Loader2 size={16} className="animate-spin text-[var(--color-muted)]" />}
      {shown?.length === 0 && <p role="status" className="text-[13px] text-[var(--color-muted)]">{renders?.length ? t("renders.noneFound") : t("renders.none")}</p>}
      <ul ref={list} className="space-y-1.5">
        {shown?.map((r) => {
          const duration = durations.get(r);
          const action = active === r && state.failure === "blocked" ? t("uxrenders.manual")
            : active === r && state.playing ? t("renderplay.pause")
            : active === r && state.position ? t("renderplay.resume") : t("renders.play");
          return (
          <li key={key(r)} data-mcp-row={`render ${r.file} (${r.project})`} className="rounded-lg border border-[var(--color-border)] bg-[var(--color-surface)] px-3 py-2 space-y-1.5">
            <div className="flex flex-wrap items-center gap-2">
              <button onClick={() => {
                if (active !== r || (state.failure && state.failure !== "temporary" && state.failure !== "blocked")) transport.select(r);
                else if (state.playing) transport.pause();
                else transport.resume();
              }} className="inline-flex items-center gap-1.5 min-h-9 rounded-lg px-3 text-xs font-semibold bg-[var(--color-accent)] text-[var(--color-on-accent)]" title={action} aria-label={`${action} · ${r.file} · ${r.project}`}>
                {active === r && state.playing ? <Pause size={13} /> : <Play size={13} />}
                {action}
              </button>
              <div className="min-w-0 flex-1 basis-48">
                <div className="text-[13px] font-medium break-all" title={r.file}>{r.file}</div>
                <div className="text-[11px] text-[var(--color-muted)] [overflow-wrap:anywhere]">
                  <span className="tabnum">{duration ? playbackTime(duration, i18n.language) : t("renderplay.unknown")}</span>
                  {" · "}{r.project} · {when(r.mtime)} · {(r.bytes / 1_048_576).toLocaleString(i18n.language, { minimumFractionDigits: 1, maximumFractionDigits: 1 })} {t("units.mb")}
                </div>
              </div>
              <button onClick={() => onOpen(r.pid)} className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] text-xs hover:border-[var(--color-accent)]"><SquarePen size={14} />{t("renders.openProject")}</button>
            </div>
            {active === r && state.failure && <p role="alert" className="text-xs text-[var(--color-warn)]">{t(`renderplay.${state.failure}`)}</p>}
            {active === r && !state.failure && <RenderPlayback state={state} transport={transport} />}
            <div className="flex flex-wrap items-center gap-1.5">
              <FileActions pid={r.pid} file={r.file} label={t("renders.save")} />
              {r.recipe && <button onClick={() => setRecipe(r)} className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)]"><FileJson size={13} />{t("renders.recipe")}</button>}
            </div>
          </li>
          );
        })}
      </ul>
      {recipe && <RecipeDialog render={recipe} onClose={() => setRecipe(null)} />}
    </div>
  );
}
