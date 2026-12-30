import { useState } from "react";
import { useTranslation } from "react-i18next";
import { safeGap, type ActingChannel, type Observation } from "../../lib/directorReview";
import ShorterGapAudition from "./ShorterGapAudition";

export default function DirectorProsody({ channel, block, snapshot, observation, label, onClose }: {
  channel: ActingChannel; block: string; snapshot: string; observation: Observation;
  label: (id: string) => string; onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const number = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 2 }).format;
  const milliseconds = new Intl.NumberFormat(i18n.language, { style: "unit", unit: "millisecond" });
  const time = (samples: number) => milliseconds.format(samples * 1000 / observation.sample_rate);
  const { melody, timing, previous, next } = observation;
  const pitch = !observation.reason && melody && "span_st" in melody && Number.isFinite(melody.span_st) ? melody : null;
  const pauses = !observation.reason && timing && "pauses" in timing && Array.isArray(timing.pauses) ? timing.pauses : null;
  const line = label(block);
  return <section className="grid gap-2">
    <strong>{line}</strong>
    <p>{t("fk048.limit")}</p>
    <ShorterGapAudition channel={channel} block={block} snapshot={snapshot} observation={observation} onClose={onClose}>
      {revealed => <>
        <p>{t(pitch ? "fk048.measured" : "fk048.insufficient")}</p>
        {!pauses && <p>{t("fk048.noTiming")}</p>}
        {!revealed && <button className="text-left underline" aria-expanded={expanded}
          onClick={() => setExpanded(!expanded)}>{t("fk048.details")}</button>}
        {(revealed || expanded) && <>
          {pitch && <>
            <p>{t("fk041.span_st")} · {number(pitch.span_st)}</p>
            <p>{t("fk041.final_st_per_s")} · {pitch.final_st_per_s !== null && Number.isFinite(pitch.final_st_per_s)
              ? number(pitch.final_st_per_s) : t("fk041.absent")}</p>
          </>}
          {[previous, next].map((neighbor, index) => neighbor && <p key={index}>
            {t("fk048.join", {
              from: index ? line : label(neighbor.id), to: index ? label(neighbor.id) : line,
              time: neighbor.reason === null && neighbor.speech_gap_samples !== null && Number.isFinite(neighbor.speech_gap_samples)
                ? time(neighbor.speech_gap_samples) : t("fk041.absent"),
            })}
          </p>)}
          {pauses?.map((pause, index) => <p key={index}>
            {t("fk048.pause", { index: number(index + 1), interval: pause.quiet
              ? time(pause.quiet[0]) + " – " + time(pause.quiet[1]) : t("fk041.absent") })}
            {" · "}{t(pause.suspected_inside_word ? "fk048.compound"
              : safeGap(observation, pause) ? "fk048.confirmed" : "fk048.unsafe")}
          </p>)}
        </>}
      </>}
    </ShorterGapAudition>
  </section>;
}
