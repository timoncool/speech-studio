import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { pairedClip, safeGap, verifiedGap, type ActingChannel, type BlindPair, type Observation } from "../../lib/directorReview";
import { BlindPlayer } from "./DirectorCompare";

type Trial = {
  request: string; index: number; urls: string[];
  pair?: BlindPair;
};

export default function ShorterGapAudition({ channel, block, snapshot, observation, onClose, children }: {
  channel: ActingChannel; block: string; snapshot: string; observation: Observation;
  onClose: () => void; children: (revealed: boolean) => React.ReactNode;
}) {
  const { t, i18n } = useTranslation();
  const current = useRef<Trial | null>(null);
  const [pair, setPair] = useState<BlindPair>();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [answer, setAnswer] = useState<{ original: string; removed: number; choice: string }>();
  const cancel = useCallback(async (trial: Trial) => {
    await channel.gap(block, trial.request, { action: "cancel" });
  }, [channel, block]);
  const release = useCallback(() => {
    const trial = current.current;
    current.current = null;
    if (!trial) return;
    for (const url of trial.urls) URL.revokeObjectURL(url);
    void cancel(trial).catch(() => console.error("prosody_cancel_failed"));
  }, [cancel]);
  useLayoutEffect(() => release, [release]);
  const fail = useCallback(() => {
    release();
    setFailed(true);
  }, [release]);

  async function prepare(index: number) {
    if (current.current) return;
    const trial: Trial = { request: crypto.randomUUID(), index, urls: [] };
    current.current = trial;
    setBusy(true);
    try {
      const result = await channel.gap(block, trial.request, {
        action: "prepare", snapshot, fingerprint: observation.fingerprint, pause_index: index,
      }) as { request_id: string; sides: string[] };
      if (current.current !== trial) {
        // Cancellation may have arrived before the server registered the request.
        await cancel(trial).catch(() => console.error("prosody_cancel_failed"));
        return;
      }
      if (result?.request_id !== trial.request || Object.keys(result).length !== 2
        || !Array.isArray(result.sides) || result.sides.length !== 2
        || result.sides[0] !== "a" || result.sides[1] !== "b") throw Error("acting_response");
      const clips = await Promise.all((["a", "b"] as const).map(async side =>
        pairedClip(await channel.gap(block, trial.request, { action: "audio", side }))));
      if (current.current !== trial) return;
      const length = clips[0].length;
      if (length !== clips[1].length || length < observation.end - observation.start) throw Error("acting_response");
      const [a, b] = clips.map(({ blob, ...clip }) => {
        const url = URL.createObjectURL(blob);
        trial.urls.push(url);
        return { ...clip, url };
      });
      trial.pair = { comparison_token: trial.request, a, b, sample_rate: observation.sample_rate,
        interval: [0, length], lead_in: 0 };
      setPair(trial.pair);
      setBusy(false);
    } catch {
      if (current.current === trial) fail();
    }
  }

  async function reveal(choice: "a" | "b" | "tie") {
    const trial = current.current;
    if (!trial?.pair) return;
    setBusy(true);
    try {
      const reply = await channel.gap(block, trial.request, { action: "reveal" });
      if (current.current !== trial) return;
      const result = verifiedGap(reply, observation, trial.index, trial.pair.a.length);
      setAnswer({ original: result.original, removed: result.removed_samples, choice });
      setBusy(false);
      release();
    } catch {
      if (current.current === trial) fail();
    }
  }

  if (failed) return <p role="alert">{t("fk040.unavailable")}</p>;
  if (busy) return <button className="underline" onClick={onClose}>{t("common.cancel")}</button>;
  if (answer) return <>
    <p role="status">{t("fk048.result", {
      original: answer.original.toUpperCase(), shorter: answer.original === "a" ? "B" : "A",
      time: new Intl.NumberFormat(i18n.language, { style: "unit", unit: "millisecond" })
        .format(answer.removed * 1000 / observation.sample_rate),
    })}</p>
    <p>{answer.choice === "tie" ? t("ab.tie") : t("fk048.preference", { side: answer.choice.toUpperCase() })}</p>
    {children(true)}
  </>;
  if (pair) return <>
    <p>{t("fk041.notice")}</p>
    <BlindPlayer pair={pair} preference onClose={onClose} onError={fail} onPick={choice => void reveal(choice)} />
  </>;
  const timing = observation.timing;
  return <>
    {timing && "pauses" in timing && timing.pauses.map((pause, index) => safeGap(observation, pause) &&
      <button key={index} className="rounded border border-[var(--color-border)] p-2" onClick={() => void prepare(index)}>
        {t("fk048.compare", { index: (index + 1).toLocaleString(i18n.language) })}
      </button>)}
    {children(false)}
  </>;
}
