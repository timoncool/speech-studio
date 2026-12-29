import { useTranslation } from "react-i18next";
import type { DialoguePair } from "../../lib/listen";
import FileActions from "../speech/FileActions";

export default function DialogueLanes({ pid, pair, lane, select, speakers }: {
  pid: string; pair: DialoguePair; lane?: 0 | 1; select: (lane?: 0 | 1) => void; speakers: Record<string, string>;
}) {
  const { t, i18n } = useTranslation();
  const button = "rounded-lg border border-border px-2 py-1 aria-pressed:border-accent aria-pressed:text-accent";
  return <section aria-label={t("idea11.title")} className="px-3 py-2 flex flex-wrap items-center gap-2 text-[12px] max-h-[30vh] overflow-auto">
    <button className={button} aria-pressed={lane === undefined} onClick={() => select()}>{t("idea11.mix")}</button>
    {pair.tracks.map(track => {
      const n = (track.lane + 1).toLocaleString(i18n.language);
      const key = pair.speakers[track.lane];
      return <div key={track.lane} className="flex flex-wrap items-center gap-1 min-w-0 max-w-full">
        <button className={button} aria-pressed={lane === track.lane} onClick={() => select(track.lane)}>
          {t("idea11.track", { n })}{key && Object.hasOwn(speakers, key) && <span> · {speakers[key]}</span>}
        </button>
        <FileActions pid={pid} file={track.file} label={t("idea11.save", { n })} />
      </div>;
    })}
  </section>;
}
