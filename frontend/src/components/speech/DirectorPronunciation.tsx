import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { expired, pronunciation, type Pronunciation } from "../../lib/directorReview";

type Props = {
  pid: string; snapshot: string; blockId: string; take: number;
};

export default function DirectorPronunciation(props: Props) {
  return <PronunciationTake key={JSON.stringify([props.pid, props.snapshot, props.blockId, props.take])} {...props} />;
}

function PronunciationTake({ pid, snapshot, blockId, take }: Props) {
  const { t, i18n } = useTranslation();
  const [data, setData] = useState<Pronunciation | null>(null);
  const [issue, setIssue] = useState<"pairExpired" | "loadFailed" | "playbackFailed" | null>(null);
  const [playing, setPlaying] = useState(false);
  const audio = useRef<HTMLAudioElement | null>(null);
  const seconds = new Intl.NumberFormat(i18n.language, { style: "unit", unit: "second", maximumFractionDigits: 3 });
  const number = new Intl.NumberFormat(i18n.language);

  function stop() {
    const player = audio.current;
    if (player) {
      audio.current = null;
      player.onended = player.onerror = null;
      player.pause();
      player.removeAttribute("src");
      player.load();
    }
    setPlaying(false);
  }

  useLayoutEffect(() => {
    let current = true;
    pronunciation(pid, { snapshot, block_id: blockId, take }).then(result => {
      if (current) setData(result);
    }, reason => {
      if (current) setIssue(expired(reason) ? "pairExpired" : "loadFailed");
    });
    return () => { current = false; stop(); };
  }, [pid, snapshot, blockId, take]);

  async function play() {
    if (!data || playing) return stop();
    setIssue(null);
    const player = new Audio(data.url);
    audio.current = player;
    setPlaying(true);
    player.onended = stop;
    const fail = () => {
      if (audio.current !== player) return;
      stop();
      setIssue("playbackFailed");
    };
    player.onerror = fail;
    try { await player.play(); } catch { fail(); }
  }

  const differences = data?.diff?.filter(word => word.op !== "same");
  return <section className="space-y-2">
    {issue && <p role="alert">{t(`directorCompareUi.${issue}`)}</p>}
    {data && <>
      <p>{t("directorCompareUi.audibleInterval", {
        start: seconds.format(data.start / data.sample_rate), end: seconds.format(data.end / data.sample_rate),
      })}</p>
      <button className="rounded border px-3 py-1" onClick={play}>
        {playing ? t("transport.stop") : t("directorCompareUi.pronunciation")}
      </button>
      {data.status === "listen" ? <p>{t("directorCompareUi.audioOnly")}</p> : <>
        {(data.status === "partial" || !data.coverage.complete) && <p>{t("directorCompareUi.partialCheck")}</p>}
        {data.coverage.timed != null && data.coverage.heard != null && <p>{t("directorCompareUi.checkedWords", {
          checked: number.format(data.coverage.timed), total: number.format(data.coverage.heard),
        })}</p>}
        {data.spoken && <p>{data.spoken}</p>}
        {data.heard && <p>{data.heard}</p>}
        {!!differences?.length && <>
          <strong>{t("directorCompareUi.differences")}</strong>
          {differences.map((word, index) => <p key={index}>
            {word.expected && <del>{word.expected}</del>} {word.heard && <ins>{word.heard}</ins>}
          </p>)}
        </>}
      </>}
    </>}
  </section>;
}
