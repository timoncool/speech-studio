import { useCallback, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../../lib/api";
import { reviewableTake, sameRecording, speechApi, type Block, type ReferenceHint, type SpeechProject } from "../../lib/speech";
import type { DiagnosticActivity } from "./RecognitionAdvisory";

type Props = {
  pid: string;
  hints: ReferenceHint[];
  original: Block[];
  blocks: Block[];
  status: SpeechProject["status"];
  activity?: DiagnosticActivity;
  isCurrent?: () => boolean;
  invalid: boolean;
  onJump: (id: string) => void;
};

type Range = [number, number];
function valid(range?: Range): range is Range {
  return Array.isArray(range) && range.length === 2 && range.every(Number.isFinite)
    && range[0] >= 0 && range[1] > range[0];
}

const button = "rounded-md border border-[var(--color-border)] px-2 py-1 hover:border-[var(--color-accent)] focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]";

export default function ReferenceBleed({ pid, hints, original, blocks, status, activity, isCurrent, invalid, onJump }: Props) {
  const { t, i18n } = useTranslation();
  const subscribe = useCallback((notify: () => void) => activity ? activity.subscribe(notify) : () => {}, [activity]);
  const current = () => {
    try {
      return !invalid && (!activity || (!!status && !activity.read().busy && !activity.isBusy())) && (!isCurrent || isCurrent());
    } catch {
      return false;
    }
  };
  const available = useSyncExternalStore(subscribe, current);
  const numbers = new Intl.NumberFormat(i18n.language);
  const player = useRef<AbortController | null>(null);
  const [playing, setPlaying] = useState<string | null>(null);
  const [failure, setFailure] = useState<number | null>(null);

  function recording(hint: ReferenceHint) {
    const before = original.find(b => b.id === hint.block);
    const block = blocks.find(b => b.id === hint.block);
    if (!before || !block || block.hidden || before.hidden || before.text !== block.text || block.active !== hint.take
      || before.voice !== block.voice || before.own_ref?.file !== block.own_ref?.file) return null;
    const take = reviewableTake(block);
    if (!take || !sameRecording(reviewableTake(before), take)) return null;
    const state = status?.[block.id];
    if (status && (state?.state !== "ready" || state.key !== take.key)) return null;
    return take;
  }

  const rows = hints.map(hint => ({ hint, take: available ? recording(hint) : null }));
  const identity = JSON.stringify(rows.map(({ hint, take }) => [hint, take?.file, take?.key, take?.created]));
  useLayoutEffect(() => () => {
    player.current?.abort();
  }, [pid, identity, available, hints]);

  function play(index: number, side: "take" | "reference", range: Range) {
    const id = index + side;
    player.current?.abort();
    setFailure(null);
    if (playing === id) return;
    const hint = hints[index];
    const controller = new AbortController();
    const { signal } = controller;
    player.current = controller;
    setPlaying(id);
    let context: AudioContext | undefined;
    let source: AudioBufferSourceNode | undefined;
    signal.addEventListener("abort", () => {
      source?.stop();
      void context?.close();
      player.current = null;
      setPlaying(null);
    }, { once: true });

    async function start() {
      const take = recording(hint);
      if (!current() || !take) throw new Error(t("idea02.unavailable"));
      let url: string;
      if (side === "reference") {
        if (!hint.reference) throw new Error(t("idea02.unavailable"));
        const query = new URLSearchParams({ expected_revision: hint.reference.revision });
        url = api.voiceSampleUrl(hint.reference.name) + "&" + query.toString();
      } else {
        url = speechApi.takeUrl(pid, take.file);
      }
      context = new AudioContext();
      const [, response] = await Promise.all([context.resume(), fetch(url, { signal, cache: "no-store" })]);
      if (!response.ok) throw new Error(String(response.status));
      const bytes = await response.arrayBuffer();
      signal.throwIfAborted();
      const buffer = await context.decodeAudioData(bytes);
      signal.throwIfAborted();
      const [from, to] = range;
      if (!current() || !sameRecording(take, recording(hint)) || to > buffer.duration) throw new Error(t("idea02.unavailable"));
      const node = context.createBufferSource();
      node.buffer = buffer;
      node.connect(context.destination);
      node.onended = () => {
        source = undefined;
        controller.abort();
      };
      node.start(0, from, to - from);
      source = node;
    }
    void start().catch(() => {
      if (signal.aborted) return;
      setFailure(index);
      controller.abort();
    });
  }

  return (
    <section className="space-y-2 rounded-lg border border-[var(--color-border)] p-3 text-[12px] break-words">
      <h3 className="font-semibold">{t("idea02.title")}</h3>
      {rows.map(({ hint, take }, index) => {
        const { take_range, reference } = hint;
        const number = blocks.findIndex(b => b.id === hint.block) + 1;
        const label = t("idea02.jump", { block: numbers.format(number), take: numbers.format(hint.take) });
        const canCompare = reference && reference.name?.trim() && reference.revision?.trim() && valid(reference.range);
        return (
          <div key={index} role="group" aria-label={number ? label : undefined} className="space-y-1">
            {take && <button type="button" className="text-[var(--color-accent)] hover:underline" onClick={() => {
              player.current?.abort();
              if (current() && recording(hint)) onJump(hint.block);
              else setFailure(index);
            }}>{label}</button>}
            <p>{hint.kind === "possible" ? t("idea02.possible") : t("idea02.listen")}</p>
            {take && <div className="flex flex-wrap gap-2">
              {valid(take_range) && <button type="button" className={button} onClick={() => play(index, "take", take_range)}>
                {playing === index + "take" ? t("idea02.stop") : t("idea02.take")}
              </button>}
              {canCompare && <button type="button" className={button} onClick={() => play(index, "reference", reference.range)}>
                {playing === index + "reference" ? t("idea02.stop") : t("idea02.reference")}
              </button>}
            </div>}
            {(!take || !valid(take_range) || !canCompare || failure === index) &&
              <p role="alert" className="text-[var(--color-warn)]">{t("idea02.unavailable")}</p>}
          </div>
        );
      })}
    </section>
  );
}
