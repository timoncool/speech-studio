import { useEffect, useMemo, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { apiFetch, coded } from "../../lib/api";
import { listenApi, type ListenProject } from "../../lib/listen";
import type { Interval } from "../../lib/listenProcess";
import { needsRefinement, pauses, peak, type Region } from "../../lib/regionEffect";
import { useSetupStatus } from "../../lib/useSetupStatus";
import { errorText } from "../../lib/voices";

type Props = {
  pid: string; project: ListenProject; range: Interval | null; limit: number;
  cursor: number; setCursor: (time: number) => void; bounds: ReactNode;
  children: (selection: { context: Interval; regions: Region[] }) => ReactNode;
};

export default function RegionEffect({ pid, project, range, limit, cursor, setCursor, bounds, children }: Props) {
  const { t, i18n } = useTranslation();
  const { status, error } = useSetupStatus();
  const installed = !error && status?.components.some(item => item.id === "dpdfnet" && item.installed);
  const [audio, setAudio] = useState<AudioBuffer>();
  const [failure, setFailure] = useState<string>();
  useEffect(() => {
    const controller = new AbortController();
    async function decode() {
      const response = await apiFetch(listenApi.audioUrl(pid), { signal: controller.signal });
      if (!response.ok) return coded<never>(response);
      const bytes = await response.arrayBuffer();
      controller.signal.throwIfAborted();
      const decoded = await new OfflineAudioContext(1, 1, 48000).decodeAudioData(bytes);
      if (!controller.signal.aborted) setAudio(decoded);
    }
    void decode().catch(problem => {
      if (!controller.signal.aborted) setFailure(errorText(problem));
    });
    return () => controller.abort();
  }, [pid]);

  const start = range ? Math.max(0, range.start - 1) : 0;
  const end = range ? Math.min(limit, range.end + 1) : limit;
  const bars = useMemo(() => {
    if (!audio) return null;
    const step = (end - start) / 240;
    return Array.from({ length: 240 }, (_, i) => peak(audio, {
      start: start + i * step, end: start + (i + 1) * step,
    }));
  }, [audio, start, end]);
  const format = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 6 });
  const position = (value: number) => (value - start) * 100 / (end - start) + "%";
  const [gain, setGain] = useState("-6");
  const [denoise, setDenoise] = useState(false);
  const [batch, setBatch] = useState(false);
  const invalid = denoise ? !installed : gain === "" || Number(gain) < -40 || Number(gain) > 24;
  const refine = range && needsRefinement(project, range);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const gaps = useMemo(() => {
    if (!range) return [];
    return pauses(project, range).map(gap => ({
      gap, id: JSON.stringify(gap), energy: audio ? peak(audio, gap) : null,
      approximate: needsRefinement(project, gap),
    }));
  }, [project, range, audio]);
  const targets = batch ? gaps.filter(item => !item.approximate && picked.has(item.id)).map(item => item.gap)
    : range ? [range] : [];
  const regions: Region[] = invalid || refine ? [] : targets.map(target => denoise
    ? { ...target, effect: "denoise" } : { ...target, effect: "level", gain_db: Number(gain) });

  return <>
    <p>{t("idea10.help")}</p>
    {failure && <p role="alert" className="break-words text-warn">{failure}</p>}
    <div className="relative h-20 flex items-center bg-surface-2 overflow-hidden">
      {bars?.map((value, i) => <span key={i} className="flex-1 bg-accent" style={{ height: value === null ? 0 : Math.max(1, Math.sqrt(value) * 80) }} />)}
      {range && <div className="absolute inset-y-0 border-x border-text bg-accent/20"
        style={{ left: position(range.start), width: (range.end - range.start) * 100 / (end - start) + "%" }} />}
      <div className="absolute inset-y-0 border-l-2 border-warn" style={{ left: position(cursor) }} />
      <input type="range" min={start} max={end} step="any" aria-label={t("listen.position")}
        className="absolute inset-0 w-full h-full opacity-0 cursor-crosshair focus-visible:opacity-60"
        value={Math.max(start, Math.min(cursor, end))} onChange={e => setCursor(e.target.valueAsNumber)} />
    </div>
    <div className="flex justify-between tabnum"><span>{format.format(start)}</span>
      <span>{t("listen.position")} {format.format(cursor)}</span><span>{format.format(end)}</span></div>
    {bounds}
    {refine && <p role="alert" className="text-warn">{t("idea10.refine")}</p>}
    <div className="flex flex-wrap items-center gap-2">
      <select className="max-w-full bg-surface-2 p-1" aria-label={t("idea10.title")} value={denoise ? "denoise" : "level"}
        onChange={e => setDenoise(e.target.value === "denoise")}>
        <option value="level">{t("idea10.level")}</option>
        <option value="denoise" disabled={!installed}>{t("listen.denoise")}</option>
      </select>
      {!denoise && <label>{t("idea10.level")} <input className="w-20 bg-surface-2 p-1" type="number" min={-40} max={24} step="any"
        value={gain} onChange={e => setGain(e.target.value)} /></label>}
    </div>
    {error && <p role="alert" className="text-warn break-words">{error}</p>}
    {!installed && <p className="text-muted">{t("idea10.missing")}</p>}
    {range && <fieldset className="space-y-2">
      <label className="block"><input type="checkbox" checked={batch} onChange={e => setBatch(e.target.checked)} /> {t("idea10.batch")}</label>
      {gaps.map(({ id, gap, energy, approximate }) => <label key={id} className="block">
        <input type="checkbox" disabled={approximate} checked={batch && picked.has(id)} onChange={e => {
          const next = new Set(picked);
          if (e.target.checked) next.add(id);
          else next.delete(id);
          setPicked(next);
          setBatch(true);
        }} /> {t("listenProcess.range", { start: format.format(gap.start), end: format.format(gap.end) })}{" "}
        {energy === null ? t("idea10.unknown") : energy >= 0.001 ? t("idea10.energy_without_words") : t("idea10.quiet")}
        {approximate && <span className="block text-warn">{t("idea10.refine")}</span>}
      </label>)}
    </fieldset>}
    {range && children({ context: { start, end }, regions })}
  </>;
}
