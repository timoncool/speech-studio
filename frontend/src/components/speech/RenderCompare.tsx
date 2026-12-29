import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { LAYER_OPENED, useEscapeLayer } from "../../lib/escape";
import type { Render } from "../../lib/speech";
import type { PlaybackState, RenderTransport } from "../../lib/renderPlayback";
import { readPreviewVolume, renderKey, volumeKey, type Pair, type Participant } from "../../lib/renderCompare";
import RenderPlayback from "./RenderPlayback";

const button = "min-w-0 rounded-lg border border-[var(--color-border)] px-3 py-2 hover:border-[var(--color-accent)] aria-pressed:bg-[var(--color-accent)] aria-pressed:text-[var(--color-on-accent)] disabled:opacity-50";
const sides = [0, 1] as const;
type Side = typeof sides[number];
type Props = {
  files: Render[];
  state: PlaybackState;
  transport: RenderTransport;
  error: string | null;
  onClose: (file: Render | null) => void;
};

export default function RenderCompare({ files, state, transport, error, onClose }: Props) {
  const { t, i18n } = useTranslation();
  const [pair, setPair] = useState<Pair>([null, null]);
  const [side, setSide] = useState<Side>(0);
  const [blind, setBlind] = useState(false);
  const [picked, setPicked] = useState<Side | null>(null);
  const [volume, setVolume] = useState(readPreviewVolume);
  const firstSide = useRef<HTMLButtonElement>(null);
  const active = pair[side];
  const labels = [t("rendercompare.a"), t("rendercompare.b")];
  const name = (file: Render) => `${file.file} · ${file.project} (${file.pid})`;
  const present = (file: Render) => files.some(item => renderKey(item) === renderKey(file));
  const ready = pair.every(item => item?.revision && !item.failure);
  const close = () => onClose(blind ? null : pair[picked ?? side]?.file ?? null);
  useEscapeLayer(close, true, false);
  useLayoutEffect(() => {
    if (blind) firstSide.current?.focus();
    window.addEventListener(LAYER_OPENED, resetRound);
    return () => window.removeEventListener(LAYER_OPENED, resetRound);
  }, [blind]);
  useLayoutEffect(() => {
    const leave = () => onClose(null);
    window.addEventListener("pagehide", leave);
    return () => window.removeEventListener("pagehide", leave);
  }, [onClose]);
  useLayoutEffect(() => {
    if (pair.some(item => item && !item.failure && !present(item.file))) onClose(null);
  });

  function resetRound() {
    setBlind(false);
    setPicked(null);
  }

  function listen(next: Side, item: Participant, switching = false) {
    setSide(next);
    let revision = item.revision;
    const update = (failure: PlaybackState["failure"]) => {
      const participant = { file: item.file, revision, failure };
      setPair(previous => {
        const result: Pair = [...previous];
        result[next] = participant;
        return result;
      });
    };
    transport.select(item.file, {
      volume: volume.level, revision,
      verified: value => { revision = value; update(null); },
      failed: reason => { resetRound(); update(reason); },
    }, switching);
  }

  function replace(index: Side, value: string) {
    resetRound();
    const file = files.find(item => renderKey(item) === value);
    const next: Pair = [...pair];
    const participant = file ? { file, revision: "", failure: null } : null;
    next[index] = participant;
    setPair(next);
    setSide(index);
    if (participant) listen(index, participant);
    else transport.stop();
  }

  function startBlind() {
    const [first, second] = pair;
    if (!first || !second || !ready) return;
    const shuffled: [Participant, Participant] = Math.random() < 0.5 ? [second, first] : [first, second];
    setPair(shuffled);
    setBlind(true);
    setPicked(null);
    listen(0, shuffled[0]);
  }

  return (
    <section aria-label={t("rendercompare.title")} className="min-w-0 space-y-3 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface)] p-3 text-xs break-words">
      <h3 className="font-semibold">{t("rendercompare.title")}</h3>
      <p className="text-[var(--color-muted)]">{t("rendercompare.hint")}</p>
      {!blind && error && <p role="alert">{error}</p>}
      {(volume.error || state.storageError) && <p role="alert">{t("renderplay.storage")}</p>}
      {sides.map(index => {
        const item = pair[index];
        const other = pair[1 - index];
        return <div key={index} className="space-y-1">
          {!blind && <select autoFocus={index === 0} aria-label={labels[index]} value={item ? renderKey(item.file) : ""}
            className="w-full min-w-0 rounded-md bg-[var(--color-surface-2)] p-2"
            onChange={event => replace(index, event.currentTarget.value)}>
            <option value="">{t("rendercompare.select")}</option>
            {files.filter(file => !other || renderKey(file) !== renderKey(other.file)).map(file =>
              <option key={renderKey(file)} value={renderKey(file)}>{name(file)}</option>)}
          </select>}
          <button ref={index === 0 ? firstSide : undefined} className={button} disabled={!item || !!item.failure} aria-pressed={!!item && side === index}
            onClick={() => { if (item && side !== index) listen(index, item, true); }}>{labels[index]}</button>
          {!blind && item && <p className="break-all">{name(item.file)}</p>}
          {item?.failure && <p role="alert" className="text-[var(--color-warn)]">{t(`renderplay.${item.failure}`)}</p>}
          {item?.failure && present(item.file) && item.failure !== "changed" && item.failure !== "missing" &&
            <button className={button} onClick={() => listen(index, item, true)}>{t("url.retry")}</button>}
        </div>;
      })}
      <label className="block">{t("rendercompare.volume")} · {volume.level.toLocaleString(i18n.language, { style: "percent" })}
        <input type="range" aria-label={t("rendercompare.volume")} className="block w-full min-w-0 h-8 accent-[var(--color-accent)]"
          min={0} max={1} step={0.01} value={volume.level} onChange={event => {
            const level = event.currentTarget.valueAsNumber;
            transport.previewVolume(level);
            try {
              localStorage.setItem(volumeKey, String(level));
              setVolume({ level, error: false });
            } catch {
              setVolume({ level, error: true });
            }
          }} />
      </label>
      <button className={button} disabled={!state.playing && (!active?.revision || !!active.failure || state.checking)}
        onClick={() => state.playing ? transport.pause() : transport.resume()}>
        {state.playing ? t("renderplay.pause") : t("renders.play")}
      </button>
      {active && !active.failure && <RenderPlayback preview state={state} transport={transport} />}
      {picked !== null && <p role="status">{t("rendercompare.picked", { side: labels[picked] })}</p>}
      <div className="flex flex-wrap gap-2">
        {blind ? <>
          <button className={button} disabled={!ready || !state.heard || state.checking || !!state.failure}
            onClick={() => { setPicked(side); setBlind(false); }}>{t("rendercompare.pick", { side: labels[side] })}</button>
          <button className={button} onClick={() => setBlind(false)}>{t("rendercompare.reveal")}</button>
        </> : <>
          <button className={button} disabled={!ready || state.checking} onClick={startBlind}>{t("rendercompare.blind")}</button>
          {active && !active.failure && <button className={button} onClick={() => onClose(active.file)}>
            {t("rendercompare.back", { side: labels[side] })}
          </button>}
        </>}
        <button className={button} onClick={close}>{t("a11y.close")}</button>
      </div>
    </section>
  );
}
