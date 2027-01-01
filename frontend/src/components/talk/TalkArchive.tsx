import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ApiError } from "../../lib/api";
import { speechApi, type HistoryTake } from "../../lib/speech";
import { acquireArchive, retentionChoices, talkApi, type ArchiveCard, type ArchivePolicy } from "../../lib/talk";
import { useRecentProjects } from "../../lib/useRecentProjects";
import { errorText } from "../../lib/voices";
import UndoToast from "../UndoToast";

const button = "rounded-lg border border-[var(--color-border)] px-3 py-2 hover:border-[var(--color-accent)] disabled:opacity-50";

function Policy() {
  const { t } = useTranslation();
  const [policy, setPolicy] = useState<ArchivePolicy | null>(null);
  const [choice, setChoice] = useState<ArchivePolicy["retention"]>("keep");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [request, setRequest] = useState(0);
  useEffect(() => {
    let disposed = false;
    talkApi.policy().then((value) => {
      if (disposed) return;
      setPolicy(value);
      setChoice(value.retention);
      setError(null);
    }, (e: unknown) => { if (!disposed) setError(errorText(e)); });
    return () => { disposed = true; };
  }, [request]);
  const save = async () => {
    if (!policy) return;
    setSaving(true);
    try {
      const result = await talkApi.savePolicy({ retention: choice, revision: policy.revision });
      setPolicy(result);
      setChoice(result.retention);
      setError(null);
    } catch (e) {
      if (e instanceof ApiError && e.code === "archive_policy_changed") {
        setPolicy(null);
        setError(t("talkArchive.conflict", { detail: errorText(e) }));
      } else setError(errorText(e));
    } finally {
      setSaving(false);
    }
  };
  return (
    <fieldset disabled={saving} aria-label={t("talkArchive.policy")} className="min-w-0 space-y-2">
      <p className="text-[var(--color-muted)]">{t("talkArchive.note")}</p>
      {policy && <div className="flex flex-wrap gap-2">
        <select aria-label={t("talkArchive.policy")} className={`${button} max-w-full`} value={choice}
          onChange={(event) => setChoice(event.target.value as ArchivePolicy["retention"])}>
          {retentionChoices.map((item) => <option key={item} value={item}>{t(`talkArchive.${item}`)}</option>)}
        </select>
        <button className={button} disabled={policy.retention === choice} onClick={() => void save()}>{t("talkArchive.save")}</button>
      </div>}
      {error && <p role="alert">{error} <button className={button} onClick={() => {
        setPolicy(null);
        setRequest(request + 1);
      }}>{t("talkArchive.reload")}</button></p>}
    </fieldset>
  );
}

type Consumer = { token: symbol; close: () => Promise<void> };

function consumerFor(pid: string, kind: "reader" | "player", fail: (error: unknown) => void) {
  const ready = acquireArchive(pid, kind, false, fail).catch((error: unknown) => {
    fail(error);
    return null;
  });
  return { ready, close: async () => { await (await ready)?.(); } };
}

export default function TalkArchive() {
  const { t, i18n } = useTranslation();
  const { projects, loadError, load, removed } = useRecentProjects(talkApi.archive);
  const [selected, setSelected] = useState<string | null>(null);
  const [takes, setTakes] = useState<HistoryTake[] | null>(null);
  const [playing, setPlaying] = useState<HistoryTake | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [undo, setUndo] = useState<ArchiveCard | null>(null);
  const reader = useRef<Consumer | null>(null);
  const preview = useRef<Consumer | null>(null);
  const closing = useRef(new Set<Promise<void>>());
  const dismiss = useCallback(() => setUndo(null), []);
  const report = useCallback((e: unknown) => {
    console.error("[ERROR] Live archive:", e);
    setError(errorText(e));
  }, []);
  const retire = useCallback((consumer: Consumer | null) => {
    if (!consumer) return;
    const pending = consumer.close().finally(() => closing.current.delete(pending));
    closing.current.add(pending);
    return pending;
  }, []);
  const stop = useCallback(async () => {
    const current = preview.current;
    preview.current = null;
    setPlaying(null);
    await retire(current);
  }, [retire]);
  const releaseConsumers = useCallback(async () => {
    const current = reader.current;
    reader.current = null;
    const player = preview.current;
    preview.current = null;
    await Promise.all([retire(player), retire(current)]);
  }, [retire]);
  const leave = useCallback(() => {
    setSelected(null);
    setTakes(null);
    setPlaying(null);
    return releaseConsumers();
  }, [releaseConsumers]);

  if (selected && projects && !projects.some((card) => card.pid === selected)) {
    setSelected(null);
    setTakes(null);
    setPlaying(null);
  }
  useEffect(() => () => { void releaseConsumers().catch(report); }, [releaseConsumers, report]);
  // Detach the invalidated reader before a click can install its replacement.
  useLayoutEffect(() => {
    if (selected === null && reader.current) void releaseConsumers().catch(report);
  }, [selected, projects, releaseConsumers, report]);

  const select = async (pid: string) => {
    setError(null);
    void leave().catch(report);
    setSelected(pid);
    const token = Symbol();
    const fail = (e: unknown) => {
      if (reader.current?.token !== token) return;
      report(e);
      void leave().catch(report);
    };
    const consumer = { token, ...consumerFor(pid, "reader", fail) };
    reader.current = consumer;
    try {
      await consumer.ready;
      if (reader.current !== consumer) return;
      const result = await speechApi.history(pid);
      if (reader.current === consumer) setTakes(result.takes.filter((take) => take.pid === pid));
    } catch (e) { fail(e); }
  };

  const play = async (take: HistoryTake) => {
    setError(null);
    void stop().catch(report);
    if (playing === take) return;
    setPlaying(take);
    let audio: HTMLAudioElement | undefined;
    const token = Symbol();
    const fail = (e: unknown) => {
      if (preview.current?.token !== token) return;
      report(e);
      void stop().catch(report);
    };
    const lease = consumerFor(take.pid, "player", fail);
    const consumer = { token, close: async () => {
      audio?.pause();
      await lease.close();
    } };
    preview.current = consumer;
    try {
      await lease.ready;
      if (preview.current !== consumer) return;
      audio = new Audio(speechApi.takeUrl(take.pid, take.file));
      audio.onended = () => { if (preview.current === consumer) void stop().catch(report); };
      audio.onerror = () => fail(audio?.error?.message || t("talkArchive.audioError"));
      await audio.play();
    } catch (e) { fail(e); }
  };

  const change = async (card: ArchiveCard, action: "promote" | "delete") => {
    setBusy(true);
    setError(null);
    try {
      await Promise.all([leave(), ...closing.current]);
      if (action === "promote") await talkApi.promote(card.pid, card.live.revision);
      else {
        const result = await speechApi.remove(card.pid);
        if (result.deleted !== card.pid) throw new ApiError("invalid_response", "deleted");
        setUndo(card);
      }
      removed(card.pid);
    } catch (e) {
      report(e);
      void load();
    } finally { setBusy(false); }
  };

  const restore = async () => {
    if (!undo) return;
    try {
      const result = await speechApi.restore(undo.pid);
      if (result.restored !== undo.pid) throw new ApiError("invalid_response", "restored");
      void load();
    } catch (e) {
      if (e instanceof ApiError && (e.code === "restore_failed" || /Finder/i.test(e.detail))) {
        throw new Error(t("talkArchive.finder", { detail: errorText(e), pid: undo.pid }), { cause: e });
      }
      throw e;
    }
  };
  const date = (seconds: number) => new Date(seconds * 1000).toLocaleString(i18n.language);
  return (
    <div className="flex-1 min-h-0 overflow-y-auto p-3 space-y-3 text-[13px]">
      <details className="space-y-2">
        <summary className="cursor-pointer py-2 font-medium">{t("talkArchive.policy")}</summary>
        <Policy />
      </details>
      <button className={button} onClick={() => void load()}>{t("talkArchive.reload")}</button>
      {loadError !== null ? (
        <p role="alert">{t(projects === null ? "r34archive.failed" : "r34archive.stale", { detail: loadError })}</p>
      ) : projects === null ? (
        <p role="status">{t("r34archive.loading")}</p>
      ) : projects.length === 0 && <p role="status">{t("talkArchive.empty")}</p>}
      {error && <p role="alert">{error}</p>}
      {projects?.map((card) => (
        <fieldset key={card.pid} disabled={busy} className="min-w-0 space-y-2">
          <button className={`${button} w-full text-left`} aria-expanded={selected === card.pid}
            onClick={() => selected === card.pid ? void leave().catch(report) : void select(card.pid)}>
            <strong>{card.name}</strong>
            <span className="block">{date(card.live.created_at)} · {t("talkArchive.blocks", { n: card.blocks.toLocaleString(i18n.language) })}</span>
            {t(`talkArchive.${card.live.retention}`)}
            {card.live.expires_at !== null && <span className="block">{t("talkArchive.expires", { date: date(card.live.expires_at) })}</span>}
            {card.live.busy && <span className="block">{t("talkArchive.busy")}</span>}
          </button>
          {selected === card.pid && takes === null && <p role="status">{t("r34archive.loadingTakes")}</p>}
          {selected === card.pid && takes && <>
            {takes.length === 0 && <p role="status">{t("history.empty")}</p>}
            {takes.map((take) => (
              <button key={JSON.stringify([take.block, take.n])} className={`${button} w-full text-left`} onClick={() => void play(take)}>
                {playing === take ? t("speech.stopPlaying") : t("speech.play")} · {take.text}
              </button>
            ))}
            <div className="flex flex-wrap gap-2">
              <button className={button} onClick={() => void change(card, "promote")}>{t("talkArchive.promote")}</button>
              <button className={button} disabled={!!undo} onClick={() => void change(card, "delete")}>{t("talkArchive.delete")}</button>
            </div>
          </>}
        </fieldset>
      ))}
      {undo && <UndoToast text={t("talkArchive.deleted", { name: undo.name })} onClose={dismiss} onUndo={restore} />}
    </div>
  );
}
