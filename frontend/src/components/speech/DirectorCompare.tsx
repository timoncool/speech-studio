import { useCallback, useContext, useId, useLayoutEffect, useRef, useState } from "react";
import { useEscapeLayer } from "../../lib/escape";
import { previousContext, TimelineDecisionReload, type Trial } from "../../lib/directorMatchPrevious";
import { linkInputs } from "../../lib/blockEdits";
import DirectorMatchPrevious, { type MatchError } from "./DirectorMatchPrevious";
import { useTranslation } from "react-i18next";
import { api, ApiError, apiFetch, JobCancelledError, snapshotRev } from "../../lib/api";
import { named } from "../../lib/a11y";
import { listBaselines, type Catalog } from "../../lib/directorBaseline";
import { candidate, compare, decide, expired, type Against, type BlindPair } from "../../lib/directorReview";
import { isCloudEngine } from "../../lib/engines";
import { followJob } from "../../lib/followJob";
import { engineOf, managedTakeState, speechApi, type Block, type EngineCaps, type SpeechProject } from "../../lib/speech";
import { ActingContext } from "../../lib/performance/editor";
import { pairChannel } from "../../lib/performance/transport";
import { pairedClip, pairOrder, verifiedEvidence, type ActingChannel, type Evidence } from "../../lib/directorReview";
import TakeEvidence from "../performance/TakeEvidence";
import { useHistoricalTakes } from "../../lib/performance/useHistoricalTakes";

const control = "rounded border border-[var(--color-border)] px-2 py-1 disabled:opacity-50";
const sides = ["a", "b"] as const;
type Side = typeof sides[number];

function ActingPair({ channel, role, block, language, text, protectedTake, onClose }: {
  channel: ActingChannel; role: string; block: Block; language: string; text: string; protectedTake: boolean; onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const [request_id] = useState(() => crypto.randomUUID());
  const modeGroup = useId();
  const [tempoOnly, setTempoOnly] = useState(false);
  const [input, setInput] = useState("");
  const rate = /^\d+[.,]\d+$/.test(input) ? Number(input.replace(",", ".")) : NaN;
  const valid = !tempoOnly || (rate >= 0.7 && rate <= 1.3 && rate !== 1);
  const [planned, setPlanned] = useState<{ losses: string[]; rate?: number }>();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [ready, setReady] = useState<{ pair: BlindPair; ids: [string, string] }>();
  const [clear, setClear] = useState(false);
  const [evidence, setEvidence] = useState<Evidence>();
  const [lifetime] = useState(() => ({ closed: false, running: false, timer: 0, urls: new Set<string>() }));
  const fail = useCallback(() => {
    setFailed(true);
    setBusy(false);
    setReady(undefined);
  }, []);
  useLayoutEffect(() => {
    lifetime.closed = false;
    return () => {
      lifetime.closed = true;
      window.clearTimeout(lifetime.timer);
      for (const url of lifetime.urls) URL.revokeObjectURL(url);
      if (lifetime.running && channel.current()) {
        void channel.send("cancel", { request_id }).catch(() => console.error("acting_cancel_failed"));
      }
    };
  }, [channel, lifetime, request_id]);

  async function perform(action: () => Promise<void>) {
    setBusy(true);
    try {
      await action();
    } catch {
      if (!lifetime.closed) fail();
    }
  }

  async function plan() {
    if (!valid || planned || busy) return;
    const settings = tempoOnly ? { rate } : {};
    const candidate = {
      request_id, expected_revision: channel.revision, check: true, ...settings,
      performance: { plan_id: request_id, route: "tts_style", variant: "pair", budget: 2 },
    };
    const reply = await channel.send("plan", {
      candidate, block_id: block.id, role_id: role, confirmed: { language: true, reading: true, protected: protectedTake },
    }) as { ready: boolean; request_id: string; budget: number; losses: string[]; constraints: string[] };
    if (reply?.ready !== true || reply.request_id !== request_id || reply.budget !== 2
      || ![reply.losses, reply.constraints].every(list => Array.isArray(list)
        && list.every(item => typeof item === "string" && item.trim()))) throw Error("acting_response");
    setPlanned({ losses: reply.losses, ...settings });
    setBusy(false);
  }

  async function inspect() {
    const status = await channel.send("status", { request_id }) as { status: string; rev: number; sides?: unknown };
    if (lifetime.closed) return;
    if (status?.rev !== channel.revision || "take" in status) throw Error("acting_response");
    if (["queued", "running", "cancelling"].includes(status.status)) {
      lifetime.timer = window.setTimeout(() => void perform(inspect), 800);
      return;
    }
    lifetime.running = false;
    if (status.status !== "done") throw Error("acting_response");
    const ids = pairOrder(request_id, status.sides);
    const clips = await Promise.all(ids.map(async side => pairedClip(await channel.send("audio", { request_id, side }))));
    if (lifetime.closed) return;
    const [a, b] = clips.map(({ blob, ...clip }) => {
      const url = URL.createObjectURL(blob);
      lifetime.urls.add(url);
      return { ...clip, url };
    });
    setReady({ ids, pair: { comparison_token: request_id, a, b, sample_rate: 24000, lead_in: 0,
      interval: [0, Math.min(a.length, b.length)] } });
    setBusy(false);
  }

  async function start() {
    if (!planned || busy) return;
    const reply = await channel.send("request", { request_id, accepted_budget: 2, accepted_losses: planned.losses }) as {
      submitted: boolean; request_id: string;
    };
    if (reply?.submitted !== true || reply.request_id !== request_id) throw Error("acting_response");
    if (lifetime.closed) {
      await channel.send("cancel", { request_id });
      return;
    }
    lifetime.running = true;
    await inspect();
  }

  async function reveal(choice: Side | "tie") {
    if (!ready) throw Error("acting_response");
    const preference = choice === "tie" ? null : ready.ids[sides.indexOf(choice)];
    const reply = await channel.send("recheck", { request_id, reveal: { preference, both_clear: clear } });
    if (lifetime.closed) return;
    setEvidence(verifiedEvidence(reply, ready.ids, preference, clear));
    setBusy(false);
  }

  const number = new Intl.NumberFormat(i18n.language).format;
  const close = <button className={control} onClick={onClose}>{t("common.cancel")}</button>;
  if (failed) return <section>
    <p role="alert">{t("fk040.unavailable")} {!planned && !tempoOnly && t("pairChoice.advice")}</p>
    {close}
  </section>;
  if (busy) return <section><p role="status">{t("status.working")}</p>{close}</section>;
  if (ready && evidence && planned) return <>
    <TakeEvidence evidence={evidence} first={ready.ids[0]} rate={planned.rate} />
    <p>{t("fk048.limit")}</p>
    {ready.ids.map((id, index) => {
      const side = evidence.control === id ? "control" : "attempt";
      const span = evidence.report.measurements?.span_st;
      const status = span && "Ok" in span ? "fk048.measured"
        : span?.Err[side] ? "fk048.insufficient" : "fk041.absent";
      return <p key={id}>{sides[index].toUpperCase()} · {t(status)}</p>;
    })}
    <button className={control} onClick={onClose}>{t("a11y.close")}</button>
  </>;
  if (ready) return <section className="space-y-2">
    <p>{t("fk041.notice")}</p>
    <label><input type="checkbox" checked={clear} onChange={event => setClear(event.target.checked)} />
      {t("fk041.clear")}</label>
    <BlindPlayer pair={ready.pair} preference onError={fail} onClose={onClose}
      onPick={choice => void perform(() => reveal(choice))} />
  </section>;
  return <section className="grid gap-2">
    <p>{t("fk040.saved", { language })}</p>
    <p>{text}</p>
    {protectedTake && <p>{t("fk040.protected")}</p>}
    <p>{t("fk041.notice")}</p>
    <fieldset className="grid gap-2" disabled={!!planned}>
      <label><input type="radio" name={modeGroup} checked={!tempoOnly} onChange={() => setTempoOnly(false)} />
        {t("pairChoice.manner")}</label>
      <label><input type="radio" name={modeGroup} checked={tempoOnly} onChange={() => setTempoOnly(true)} />
        {t("pairChoice.tempo")}</label>
      {tempoOnly && <label>
        {t("pairChoice.factor", { min: number(0.7), max: number(1.3), excluded: number(1) })}
        <input className={control} type="text" inputMode="decimal" value={input} aria-invalid={!valid}
          onChange={event => setInput(event.target.value)} />
      </label>}
    </fieldset>
    {planned ? <>
      <p>{t("manner.losses")} {planned.losses.join(", ") || t("manner.none")}</p>
      <button className={control} onClick={() => void perform(start)}>{t("fk041.start", { n: number(2) })}</button>
    </> : <button className={control} disabled={!valid} onClick={() => void perform(plan)}>{t("fk040.plan")}</button>}
    {close}
  </section>;
}

type Issue = "loadFailed" | "playbackFailed" | "generationFailed" | "decisionFailed" | "pairExpired" | "unavailableSource";

export function BlindPlayer({ pair, onError, onPick, onClose, preference = false }: {
  preference?: boolean;
  pair: BlindPair; onError: (issue: Issue, url?: string) => void; onPick: (choice: Side | "tie") => void; onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const [position, setPosition] = useState(0);
  const [playing, setPlaying] = useState<Side | null>(null);
  const [heard, setHeard] = useState(new Set<Side>());
  const lastSide = useRef<Side>("a");
  const player = useRef<{
    seek: (value: number, side: Side | null) => void;
    position: () => number;
  } | null>(null);
  const limit = Math.min(pair.interval[1], ...sides.map(side => pair.lead_in +
    Math.min(pair[side].length - pair[side].anchor, pair[side].end - pair[side].start))) / pair.sample_rate;
  const [duration, setDuration] = useState(limit);

  useLayoutEffect(() => {
    const offset = (side: Side) => (pair[side].anchor - pair.lead_in) / pair.sample_rate;
    const audio = { a: new Audio(pair.a.url), b: new Audio(pair.b.url) };
    let running: Side | null = null;
    let pending: Side | null = null;
    let time = 0;
    let end = limit;
    let version = 0;
    let disposed = false;
    let frame = 0;
    const current = () => running ? Math.max(0, audio[running].currentTime - offset(running)) : time;
    function pause() {
      version++;
      cancelAnimationFrame(frame);
      pending = running = null;
      for (const side of sides) audio[side].pause();
    }
    function fail(issue: Issue, url?: string) {
      if (disposed) return;
      pause();
      onError(issue, url);
    }
    function tick() {
      if (!running || disposed) return;
      const now = current();
      if (now >= end) return seek(0, null);
      setPosition(now);
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(tick);
    }
    function align() {
      if (disposed || running || sides.some(side => audio[side].readyState < 1)) return;
      try {
        end = Math.min(limit, ...sides.map(side => audio[side].duration - offset(side)));
        if (!(end > 0)) return fail("loadFailed");
        setDuration(end);
        if (time >= end) { time = 0; pending = null; setPlaying(null); setPosition(0); }
        for (const side of sides) audio[side].currentTime = offset(side) + time;
        if (!pending) return;
        running = pending;
        const ticket = version;
        const side = running;
        void audio[side].play().then(() => {
          if (preference && ticket === version) setHeard(previous => new Set(previous).add(side));
        }).catch(() => {
          if (ticket === version) fail("playbackFailed");
        });
        tick();
      } catch { fail("playbackFailed"); }
    }
    function seek(value: number, side: Side | null) {
      pause();
      time = value >= end ? 0 : Math.max(0, value);
      pending = value >= end ? null : side;
      if (pending) lastSide.current = pending;
      setPlaying(pending);
      setPosition(time);
      align();
    }
    player.current = { seek, position: current };
    for (const side of sides) {
      const element = audio[side];
      element.preload = "auto";
      element.onloadedmetadata = align;
      element.ontimeupdate = () => { if (running === side) tick(); };
      element.onended = () => { if (running === side) seek(0, null); };
      element.onerror = () => {
        fail("loadFailed", pair[side].url);
      };
    }
    align();
    return () => {
      disposed = true;
      pause();
      player.current = null;
      for (const element of Object.values(audio)) {
        element.onloadedmetadata = element.ontimeupdate = element.onended = element.onerror = null;
        element.removeAttribute("src");
        element.load();
      }
    };
  }, [pair, limit, onError, preference]);

  return <section className="space-y-3">
    <strong>{t("directorCompareUi.blindComparison")}</strong>
    <input type="range" className="block w-full" min={0} max={preference ? 100 : duration} step="any"
      value={preference ? Math.round(position / duration * 100) : position}
      aria-label={t("directorCompareUi.sharedPosition")}
      aria-keyshortcuts={preference ? "Space" : undefined}
      onKeyDown={event => {
        if (!preference || event.key !== " ") return;
        event.preventDefault();
        if (!event.repeat) player.current?.seek(player.current.position(), playing ? null : lastSide.current);
      }}
      aria-valuetext={preference ? undefined : new Intl.NumberFormat(i18n.language, { style: "unit", unit: "second" }).format(position)}
      onChange={event => player.current?.seek(event.target.valueAsNumber * (preference ? duration / 100 : 1), playing)} />
    {sides.map(side => {
      const params = { side: side.toUpperCase() };
      const play = t("directorCompareUi.playSide", params);
      const switchTo = t("directorCompareUi.switchSide", params);
      const accept = t(preference ? "fk041.prefer" : "directorCompareUi.acceptSide", params);
      return <div key={side} className="flex flex-wrap gap-2">
        <button className={control} {...named(play)} title={preference ? undefined : play} onClick={() => player.current?.seek(0, side)}>{play}</button>
        <button className={control} {...named(switchTo)} title={preference ? undefined : switchTo} disabled={playing === side}
          onClick={() => player.current?.seek(player.current.position(), side)}>{switchTo}</button>
        <button className={control} {...named(accept)} title={preference ? undefined : accept} disabled={preference && heard.size !== 2} onClick={() => onPick(side)}>{accept}</button>
      </div>;
    })}
    <div className="flex gap-2 flex-wrap">
      <button className={control} disabled={!playing} onClick={() => player.current?.seek(player.current.position(), null)}>{t("common.pause")}</button>
      <button className={control} onClick={() => player.current?.seek(0, null)}>{t("transport.stop")}</button>
      <button className={control} disabled={preference && heard.size !== 2} onClick={() => onPick("tie")}>{t("ab.tie")}</button>
      <button className={control} onClick={onClose}>{t("directorCompareUi.declinePair")}</button>
    </div>
  </section>;
}

type Props = {
  pid: string; project: SpeechProject; block: Block; chapter: string; snapshot: string;
  reportRevision?: number;
  onClose: () => void; onChanged: () => void;
  previousOnly?: boolean;
};

export function PreviousDialog({ flush, ...props }: Omit<Props, "snapshot" | "onClose"> & { flush: () => Promise<void> }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const [failed, setFailed] = useState(false);
  const dialog = useRef<HTMLDialogElement>(null);
  const close = () => setOpen(false);
  useEscapeLayer(close, open);
  useLayoutEffect(() => {
    if (open) dialog.current?.showModal();
  }, [open]);
  const label = t("directorPreviousUi.matchPrevious");
  return <>
    <button className={control} {...named(label)} onClick={async () => {
      setFailed(false);
      try { await flush(); setOpen(true); }
      catch { setFailed(true); }
    }}>{label}</button>
    {failed && <p role="alert">{t("directorPreviousUi.unavailable")}</p>}
    {open && <dialog ref={dialog} aria-label={label} onCancel={close}
      className="m-auto w-[min(94vw,560px)] rounded-xl glass-panel p-4 text-[var(--color-text)]">
      <button className={control} onClick={close}>{t("a11y.close")}</button>
      <DirectorCompare {...props} snapshot="" previousOnly onClose={close} />
    </dialog>}
  </>;
}

export default function DirectorCompare(props: Props) {
  const { pid, block, chapter, snapshot } = props;
  const key = JSON.stringify([pid, chapter, block.id, snapshot]);
  return <Comparison key={key} {...props} />;
}

function Comparison(props: Props) {
  const { pid, project, block, chapter } = props;
  const editor = useContext(ActingContext);
  const scope = editor?.scopes.get(block.id);
  const driver = scope?.audition;
  const revision = driver && snapshotRev(project);
  const channel = !props.previousOnly && editor?.pid === pid && (revision === undefined || revision === editor.revision)
    && (props.reportRevision === undefined || props.reportRevision === editor.revision)
    && scope?.role && scope.source !== "off" && driver
    ? pairChannel(pid, editor.revision, driver) : undefined;
  const [selected, select] = useState<ActingChannel>();
  const pairButton = useRef<HTMLButtonElement>(null);
  const restore = useRef(false);
  useLayoutEffect(() => {
    if (restore.current && !selected) {
      restore.current = false;
      pairButton.current?.focus();
    }
  }, [selected]);
  const context = engineOf(project, block) === "drama3" && previousContext(project, chapter, block);
  const identity = context && context.at !== undefined && context.at >= 0
    ? linkInputs(project, project.chapters[context.index], context.at) : null;
  if (channel && driver && scope?.role && selected === channel)
    return <ActingPair channel={channel} role={scope.role} block={block} language={driver.language}
      text={driver.text} protectedTake={driver.protectedTake} onClose={() => { restore.current = true; select(undefined); }} />;
  return <Attempt {...props} identity={identity} pairButton={pairButton} openPair={channel && (() => select(channel))} />;
}

function Attempt({ pid, project, block, chapter, snapshot, onClose, onChanged, previousOnly, identity, openPair, pairButton }: Props & {
  pairButton: React.RefObject<HTMLButtonElement | null>;
  identity: string | null; openPair?: () => void;
}) {
  const reloadTimeline = useContext(TimelineDecisionReload);
  const history = useHistoricalTakes(pid, snapshotRev(project));
  const { t } = useTranslation();
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [engine, setEngine] = useState<EngineCaps>();
  const [voices, setVoices] = useState<{ id: string; name: string }[]>([]);
  const [voice, setVoice] = useState("");
  const [rate, setRate] = useState("");
  const [check, setCheck] = useState(false);
  const [source, setSource] = useState<Against>({ against: "current" });
  const [take, setTake] = useState<number | null>(null);
  const [pair, setPair] = useState<BlindPair | null>(null);
  const [trial, setTrial] = useState<Trial | null>(null);
  const trialTake = useRef<number | null>(null);
  const [matchError, setMatchError] = useState<MatchError | null>(null);
  const [selection, setSelection] = useState<Side | null>(null);
  const [issue, setIssue] = useState<Issue | null>(null);
  const [busy, setBusy] = useState<"generate" | "compare" | "decision" | null>(null);
  const task = useRef<AbortController | null>(null);
  const trialIdentity = useRef<string | null>(null);
  useLayoutEffect(() => {
    if (!trial || trialIdentity.current === identity || (!pair && busy !== "generate" && busy !== "compare")) return;
    task.current?.abort();
    task.current = null;
    setBusy(null);
    setPair(null);
    setSelection(null);
    setMatchError("changedSource");
  }, [identity, trial, pair, busy]);
  const engineId = engineOf(project, block);
  const speed = engine?.params.find(param => param.key === "speed");
  const approved = block.review === "approved" && !(block.approved_take_inferred && block.approved_take == null)
    ? block.approved_take ?? block.active : null;
  const available = (n: number | null) => n != null && block.takes.filter(item => item.n === n && item.file.trim()).length === 1;
  const fail = useCallback((problem: Issue, url?: string) => {
    setPair(null);
    setSelection(null);
    setIssue(problem);
    if (url) {
      const attempt = task.current;
      void apiFetch(url, { headers: { Range: "bytes=0-0" }, signal: attempt?.signal }).then(response => {
        if (task.current === attempt && !attempt?.signal.aborted && response.status === 409) setIssue("pairExpired");
      }, () => {
        if (task.current === attempt && !attempt?.signal.aborted) setIssue("loadFailed");
      });
    }
  }, []);

  useLayoutEffect(() => {
    if (previousOnly) return () => task.current?.abort();
    let current = true;
    async function load() {
      const [saved, engines] = await Promise.all([listBaselines(pid, chapter), speechApi.engines()]);
      if (!current) return;
      if (saved.snapshot !== snapshot) throw new ApiError("snapshot_changed", "");
      const local = engines.engines.find(item => item.id === engineId && !item.unavailable && !isCloudEngine(item.id));
      if (!local) return fail("unavailableSource");
      const options = local.presets.map(({ id, name }) => ({ id, name }));
      if (local.clone !== "none") {
        const listing = await api.voices();
        for (const item of listing.voices) {
          if (item.audio && item.size > 0 && (!local.ref_text_required || item.transcript?.trim())
            && !options.some(option => option.id === item.name)) options.push({ id: item.name, name: item.name });
        }
      }
      if (!current) return;
      setEngine(local);
      setVoices(options);
      setCatalog(saved);
    }
    void load().catch(error => { if (current) fail(expired(error) ? "pairExpired" : "loadFailed"); });
    return () => { current = false; task.current?.abort(); };
  }, [pid, chapter, snapshot, engineId, fail, previousOnly]);

  async function prepare(number: number, signal: AbortSignal, action?: Trial) {
    setBusy("compare");
    setIssue(null);
    const saved = await listBaselines(pid, chapter);
    if (signal.aborted) return;
    if (!action && source.against === "baseline") {
      const original = catalog?.baselines.find(item => item.id === source.baseline_id);
      const latest = saved.baselines.find(item => item.id === source.baseline_id);
      if (!latest || latest.baseline_revision !== original?.baseline_revision) return fail("unavailableSource");
    }
    const against: Against = action ? { against: "current" } : source;
    const result = await compare(pid, { snapshot: saved.snapshot, block_id: block.id, candidate: number, ...against });
    if (!signal.aborted) setPair(result);
  }

  async function run(action?: Trial) {
    if (busy || (!catalog && !action)) return;
    setTrial(action ?? null);
    trialIdentity.current = identity;
    setMatchError(null);
    const controller = new AbortController();
    task.current = controller;
    const { signal } = controller;
    setIssue(null);
    let number = action ? null : take;
    try {
      if (number === null) {
        setBusy("generate");
        const request = action
          ? { snapshot: action.snapshot, block_id: block.id, check, match_previous: action.enable }
          : { snapshot, block_id: block.id, check, ...(voice && { voice }), ...(rate && { rate: Number(rate) }) };
        const { job_id } = await candidate(pid, request);
        if (!job_id?.trim()) throw new ApiError("invalid_response", "job");
        const cancel = () => {
          void api.cancelJob(job_id).catch(() => { if (task.current === controller) fail("generationFailed"); });
        };
        if (signal.aborted) return cancel();
        signal.addEventListener("abort", cancel);
        let result: unknown;
        try { result = await followJob(job_id, "synth", { signal, pid }); }
        finally { signal.removeEventListener("abort", cancel); }
        if (signal.aborted) return;
        if (!result || typeof result !== "object" || !("block_id" in result) || result.block_id !== block.id ||
          !("take" in result) || typeof result.take !== "number" || !Number.isSafeInteger(result.take) || result.take < 0) {
          throw new ApiError("invalid_response", "candidate");
        }
        number = result.take;
        if (action) trialTake.current = number;
        else {
          setTake(number);
          onChanged();
        }
      }
      await prepare(number, signal, action);
    } catch (error) {
      if (!signal.aborted && !(error instanceof JobCancelledError)) {
        if (action) setMatchError(expired(error) ? "changedSource" : action.enable ? "linkFailed" : "unlinkFailed");
        else fail(expired(error) ? "pairExpired" : number === null ? "generationFailed"
          : error instanceof ApiError && error.code === "invalid_review" ? "unavailableSource" : "loadFailed");
      }
    } finally {
      if (task.current === controller) setBusy(null);
    }
  }

  async function pick(choice: Side | "tie") {
    if (!pair || busy) return;
    if (trial && choice !== "tie" && !selection) {
      setSelection(choice);
      return;
    }
    const controller = new AbortController();
    task.current = controller;
    setPair(null);
    setBusy("decision");
    try {
      const result = await decide(pid, pair.comparison_token, choice);
      if (typeof result.changed !== "boolean") throw new ApiError("invalid_response", "decision");
      if (trial && !trial.enable && !result.changed && choice !== "tie") {
        setSelection(null);
        setMatchError(result.active === trial.block.active ? "unlinkFailed" : "changedSource");
        return;
      }
      if (result.changed) {
        try {
          if (trial && !controller.signal.aborted) {
            const saved = await speechApi.peek(pid);
            const current = saved.chapters.find(item => item.id === chapter)?.blocks.find(item => item.id === block.id);
            const link = current?.match_previous;
            const recording = current?.takes.find(item => item.n === result.active);
            if (!current || result.active !== trialTake.current || current.active !== result.active || !recording || recording.alignment_trial
              || current.own_ref?.file !== trial.block.own_ref?.file || current.own_ref?.text !== trial.block.own_ref?.text
              || current.own_ref?.whole !== trial.block.own_ref?.whole
              || (trial.enable ? !link || link.target !== block.id || link.source !== trial.source : !!link)) {
              throw new ApiError("snapshot_changed", "");
            }
          }
        } finally {
          onChanged();
          if (trial) reloadTimeline?.();
        }
      }
      if (!controller.signal.aborted) onClose();
    } catch (error) {
      if (!controller.signal.aborted) {
        setSelection(null);
        if (trial) setMatchError(expired(error) ? "changedSource" : trial.enable ? "linkFailed" : "unlinkFailed");
        else fail(expired(error) ? "pairExpired" : "decisionFailed");
      }
    } finally {
      if (!controller.signal.aborted) setBusy(null);
    }
  }

  if (pair && trial && selection) {
    const label = t(trial.enable ? "directorPreviousUi.acceptLink" : "directorPreviousUi.unlink");
    return <section>
      <p>{t("directorCompareUi.acceptSide", { side: selection.toUpperCase() })}</p>
      <button className={control} {...named(label)} onClick={() => pick(selection)}>{label}</button>
      <button className={control} onClick={onClose}>{t("common.cancel")}</button>
    </section>;
  }
  if (pair) return <BlindPlayer pair={pair} onError={fail} onPick={pick} onClose={() => {
    setPair(null);
    onClose();
  }} />;
  if (busy === "generate") return <div role="status">
    {t("directorCompareUi.generating")}
    <button className={control} onClick={() => { task.current?.abort(); setBusy(null); }}>{t("directorCompareUi.cancelGeneration")}</button>
  </div>;
  const validRate = !rate || (speed && Number(rate) >= speed.min && Number(rate) <= speed.max);
  const missing = t("directorCompareUi.unavailableSource");
  return <section className="space-y-2">
    {!previousOnly && !busy && take === null && block.takes.map(recording => {
      const state = managedTakeState(project, block.id, recording.n);
      return state && history.controls(block.id, recording, state.managed);
    })}
    {openPair && !busy && take === null && <button ref={pairButton} className={control} onClick={openPair}>{t("fk041.open")}</button>}
    {issue && !(trial && issue === "pairExpired") && <p role="alert">{t(`directorCompareUi.${issue}`)}</p>}
    {engineId === "drama3" && take === null && !busy && <DirectorMatchPrevious key={identity} pid={pid} project={project} block={block}
      chapter={chapter} snapshot={snapshot} run={run}
      error={trial && issue === "pairExpired" ? "changedSource" : matchError}
      retry={() => { setIssue(null); setMatchError(null); task.current?.abort(); }} />}
    {take !== null ? <button className={control} disabled={!!busy} onClick={() => run()}>{t("directorCompareUi.refreshPair")}</button>
      : catalog && <fieldset disabled={!!busy} className="grid gap-2">
        <legend>{t("directorCompareUi.candidate")}</legend>
        <label>{t("speech.voice")}
          <select className={control} value={voice} onChange={event => { history.stop(); setVoice(event.target.value); }}>
            <option value="">—</option>
            {voices.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}
          </select>
        </label>
        {speed && <label>{t("directorCompareUi.speakingRate")}
          <input className={control} type="number" min={speed.min} max={speed.max} step={speed.step}
            value={rate} onChange={event => setRate(event.target.value)} />
        </label>}
        <label><input type="checkbox" checked={check} onChange={event => setCheck(event.target.checked)} />
          {t("directorCompareUi.checkCandidate")}</label>
        <fieldset className="grid gap-1">
          <legend>{t("directorCompareUi.comparisonSource")}</legend>
          {(["current", "approved"] as const).map(against => {
            const disabled = !available(against === "current" ? block.active : approved);
            return <label key={against}>
            <input type="radio" name="against" checked={source.against === against} disabled={disabled} onChange={() => setSource({ against })} />
              {t(against === "current" ? "directorCompareUi.currentTake" : "directorCompareUi.approvedTake")} {disabled && missing}
            </label>;
          })}
          <strong>{t("directorCompareUi.savedSnapshot")}</strong>
          {!catalog.baselines.length && <span>{missing}</span>}
          {catalog.baselines.map(item => <label key={item.id}>
            <input type="radio" name="against" checked={source.against === "baseline" && source.baseline_id === item.id}
              onChange={() => setSource({ against: "baseline", baseline_id: item.id })} />
            {item.name}
          </label>)}
        </fieldset>
        <button className={control} disabled={!available(block.active) || !validRate} onClick={() => run()}>
          {t("directorCompareUi.generateCandidate")}
        </button>
      </fieldset>}
  </section>;
}
