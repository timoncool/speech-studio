import { useTranslation } from "react-i18next";
import type { PlaybackState, RenderTransport } from "../../lib/renderPlayback";

export function playbackTime(seconds: number, language: string) {
  return [
    Math.floor(seconds / 60).toLocaleString(language, { useGrouping: false }),
    Math.floor(seconds % 60).toLocaleString(language, { minimumIntegerDigits: 2 }),
  ].join(":");
}

export default function RenderPlayback({ state, transport, preview = false }: { state: PlaybackState; transport: RenderTransport; preview?: boolean }) {
  const { t, i18n } = useTranslation();
  const time = (seconds: number) => playbackTime(seconds, i18n.language);
  const duration = state.duration ? time(state.duration) : t("renderplay.unknown");
  return (
    <div className="flex flex-wrap items-center gap-2 text-xs min-w-0">
      {state.choice ? <>
        <button className="py-2 text-[var(--color-accent)] underline" onClick={() => transport.resume()}>
          {t("renderplay.resume")} · {time(state.position)}
        </button>
        <button className="py-2 underline" onClick={() => transport.resume(true)}>{t("renderplay.restart")}</button>
      </> : <>
        <input type="range" className="w-full min-w-0 h-7 accent-[var(--color-accent)]"
          aria-label={t("renderplay.seek")} aria-valuetext={time(state.position)}
          disabled={!state.duration} min={0} max={state.duration} step="0.1" value={state.position}
          onChange={event => transport.seek(event.currentTarget.valueAsNumber)} />
        <span className="tabnum">{time(state.position)} / {duration}</span>
      </>}
      <select aria-label={t("renderplay.speed")} value={state.speed}
        className="rounded-md p-1.5 bg-[var(--color-surface-2)]"
        onChange={event => transport.speed(Number(event.target.value))}>
        {[0.5, 0.75, 1, 1.25, 1.5, 1.75, 2].map(speed =>
          <option key={speed} value={speed}>{speed.toLocaleString(i18n.language)}×</option>)}
      </select>
      {state.checking ? <span role="status">{t("renderplay.checking")}</span> :
        !preview && <label className="flex items-center gap-2 py-1">
          <input type="checkbox" checked={state.remember} onChange={event => transport.remember(event.target.checked)} />
          {t("renderplay.remember")}
        </label>}
    </div>
  );
}
