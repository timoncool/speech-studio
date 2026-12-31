import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { reviewableTake, type Take } from "../../lib/speech";
import { stressClient, syllable, type AuditionProps, type Preview, type Word } from "../../lib/stressAudition";
import PinyinReceipt from "./PinyinReceipt";
import StressAuditionReview from "./StressAuditionReview";

export default function StressAudition(props: AuditionProps) {
  const { t } = useTranslation();
  const { pid, chapter, bid, installed } = props;
  const matches = installed.project.chapters.filter(c => c.id === chapter).flatMap(c => c.blocks.filter(b => b.id === bid));
  const block = matches.length === 1 && matches[0];
  const take = block && reviewableTake(block);
  if (!block || !take || !installed.current()) return <p role="alert">{t("stressTrial.unavailable")}</p>;
  return <Panel key={JSON.stringify([pid, chapter, bid, installed.revision, take.n, take.file, take.created, take.key, block.text])}
    {...props} source={block.text} take={take} />;
}

function auditionClient(options: Parameters<typeof stressClient>[0], take: Take, source: string) {
  let alive = false;
  return {
    client: stressClient(options, take, source, () => alive),
    activate() {
      alive = true;
      return () => { alive = false; };
    },
  };
}

function Panel({ source, take, ...props }: AuditionProps & { source: string; take: Take }) {
  const { t, i18n } = useTranslation();
  const { installed, request, pid, bid, reload, valid, focus, cancelRef } = props;
  const { client, activate } = useMemo(() => auditionClient({ installed, request, pid, bid, valid }, take, source),
    [installed, request, pid, bid, take, source, valid]);
  useLayoutEffect(activate, [activate]);
  const [list, setList] = useState<{ zh: boolean; words: Word[] }>();
  const [word, setWord] = useState<Word>();
  const [choice, setChoice] = useState<string | number>("");
  const [preview, setPreview] = useState<Preview>();
  const [busy, setBusy] = useState(false);
  const inspecting = useRef(false);
  const [error, setError] = useState(false);
  const accepted = take.source === "stress" && take.engine === "drama3";
  useEffect(() => {
    if (accepted) return;
    let active = true;
    client.words().then(value => { if (active) setList(value); }, () => { if (active) setError(true); });
    return () => { active = false; };
  }, [client, accepted]);

  async function inspect() {
    if (!word || inspecting.current || preview || !client.current()) return;
    inspecting.current = true;
    setBusy(true);
    try {
      const result = await client.preview(word, choice);
      if (client.current()) setPreview(result);
    } catch {
      if (client.current()) setError(true);
    } finally {
      inspecting.current = false;
      setBusy(false);
    }
  }

  const chars = Array.from(source);
  return <section data-mcp-secret="" data-person-only="" className="grid gap-3 break-words">
    {!accepted && <p>{t("uxdelivery.trial")}</p>}
    <p className="whitespace-pre-wrap">{word ? <>{chars.slice(0, word.start).join("")}
      <mark>{chars.slice(word.start, word.end).map((char, index) => word.start + index === choice
        ? <strong className="underline" key={index}>{char}</strong> : char)}</mark>{chars.slice(word.end).join("")}</> : source}</p>
    {accepted ? <PinyinReceipt client={client} reload={reload} /> : <>
      {!list && !error && <p role="status">{t("stressTrial.wait")}</p>}
      {list && <fieldset disabled={busy || !!preview} className="flex flex-wrap gap-2">
        <legend>{t("stressTrial.choose")}</legend>
        {list.words.map(item => <button type="button" key={item.start} data-start={item.start} aria-pressed={word === item}
          aria-current={focus?.from === item.start && focus.to === item.end && focus.expected === item.literal}
          className="rounded border p-1 aria-current:border-[var(--color-accent)] aria-pressed:font-bold aria-pressed:underline"
          onClick={() => { setWord(item); setChoice(""); setError(false); }}>
          {item.literal} ({item.start.toLocaleString(i18n.language)}–{item.end.toLocaleString(i18n.language)})
        </button>)}
        {word && (list.zh ? <label>{t("stressTrial.syllable")}
          <input autoComplete="off" spellCheck={false} value={choice} onInput={event => {
            setChoice(event.currentTarget.value);
            setError(false);
          }} />
        </label> : word.vowels?.map(vowel => <button type="button" key={vowel} aria-pressed={choice === vowel}
          onClick={() => { setChoice(vowel); setError(false); }}>
          {chars[vowel]} ({vowel.toLocaleString(i18n.language)})
        </button>))}
        {word && <button type="button" disabled={list.zh ? !syllable(choice) : typeof choice !== "number"}
          onClick={inspect}>{t("stressTrial.preview")}</button>}
      </fieldset>}
      {busy && <p role="status">{t("stressTrial.wait")}</p>}
      {error && <><p role="alert">{t(list ? "stressTrial.rejected" : "stressTrial.unavailable")}</p>
        <p>{t("stressPanel.limits")}</p></>}
      {preview && <StressAuditionReview client={client} preview={preview} choice={choice} pid={pid} take={take}
        ref={cancelRef} close={() => setPreview(undefined)} reload={reload} />}
    </>}
  </section>;
}
