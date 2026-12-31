import { useImperativeHandle, useLayoutEffect, useRef, useState, type Ref } from "react";
import { useTranslation } from "react-i18next";
import { speechApi, type Take } from "../../lib/speech";
import type { Preview, StressClient } from "../../lib/stressAudition";

function releaseAudio(group: HTMLDivElement | null) {
  group?.querySelectorAll("audio").forEach(player => {
    player.pause();
    player.removeAttribute("src");
    player.load();
  });
}

export default function StressAuditionReview({ client, preview, choice, pid, take, close, reload, ref }: {
  ref?: Ref<() => void>;
  client: StressClient; preview: Preview; choice: string | number; pid: string; take: Take;
  close: () => void; reload: () => void;
}) {
  const { t } = useTranslation();
  const [audio, setAudio] = useState<string>();
  const [phase, setPhase] = useState<"preview" | "working" | "ready" | "failed" | "saving">("preview");
  const sequence = useRef<symbol | null>(null);
  const running = useRef<"render" | "cancel" | "adopt" | null>(null);
  const players = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const group = players.current;
    return () => {
      sequence.current = null;
      running.current = null;
      releaseAudio(group);
    };
  }, [client]);
  const body = { preview_token: preview.preview_token };
  useImperativeHandle(ref, () => () => {
    if (phase !== "failed") void run("cancel");
  });

  async function run(action: "render" | "cancel" | "adopt") {
    if (!client.current()) {
      releaseAudio(players.current);
      setAudio(undefined);
      setPhase("failed");
      return;
    }
    if (running.current && !(running.current === "render" && action === "cancel")) return;
    running.current = action;
    if (action !== "render") {
      releaseAudio(players.current);
      setAudio(undefined);
    }
    const id = Symbol(action);
    sequence.current = id;
    setPhase(action === "render" ? "working" : "saving");
    try {
      let reply;
      try {
        reply = await client.send(action, body);
      } catch (error) {
        if (action !== "render" || id !== sequence.current || !client.current()) throw error;
        reply = await client.send("status", body);
      }
      if (id !== sequence.current || !client.current()) return;
      if (action === "adopt") {
        if (reply.status !== "adopted" || !Number.isSafeInteger(reply.take) || Number(reply.take) <= 0) throw Error("adopt");
        reload();
        return;
      }
      while (reply.status === "queued" || reply.status === "running" || reply.status === "cancelling") {
        await new Promise(resolve => setTimeout(resolve, 500));
        if (id !== sequence.current || !client.current()) return;
        reply = await client.send("status", body);
        if (id !== sequence.current || !client.current()) return;
      }
      if (action === "cancel") {
        if (reply.status !== "cancelled") throw Error("cancel");
        close();
        return;
      }
      const candidate = reply.candidate as { engine_text: string };
      if (reply.status !== "ready" || candidate.engine_text !== preview.engine_text) throw Error("candidate");
      const { audio } = await client.send("audio", body);
      if (id !== sequence.current || !client.current()) return;
      if (typeof audio !== "string" || !audio) throw Error("audio");
      setAudio("data:audio/flac;base64," + audio);
      setPhase("ready");
    } catch {
      if (id === sequence.current) setPhase("failed");
    } finally {
      if (id === sequence.current) running.current = null;
    }
  }

  const button = "rounded-md border border-[var(--color-border)] px-3 py-1.5 hover:border-[var(--color-accent)] disabled:opacity-40";
  return <>
    <h3 className="font-semibold">{t("uxdelivery.listen")}</h3>
    <p>{t("stressPanel.method", { method: preview.method })} {t("stressPanel.limits")}</p>
    {typeof choice === "string" && <p>{t("stressTrial.requested")} {choice}</p>}
    {preview.lexical_hint && <p>{t("stressTrial.hint")} {preview.lexical_hint}</p>}
    <p className="whitespace-pre-wrap">{t("stressTrial.input")} {preview.engine_text}</p>
    {phase === "preview" && <button type="button" className={button} onClick={() => run("render")}>{t("stressTrial.render")}</button>}
    {(phase === "working" || phase === "saving") && <p role="status">{t("stressTrial.wait")}</p>}
    {phase === "failed" && <p role="alert">{t("stressTrial.rejected")}</p>}
    <div ref={players} className="grid min-w-0 gap-2 empty:hidden" onPlayCapture={event => {
      if (!client.current() || phase !== "ready" || running.current) {
        releaseAudio(players.current);
        setAudio(undefined);
        setPhase("failed");
        return;
      }
      players.current?.querySelectorAll("audio").forEach(player => {
        if (event.target !== player) player.pause();
      });
    }}>
    {audio && <>
      <div>{t("stressTrial.original")}<audio className="w-full" aria-label={t("stressTrial.original")} controls preload="none" src={speechApi.takeUrl(pid, take.file)} /></div>
      <div>{t("stressTrial.candidate")}<audio className="w-full" aria-label={t("stressTrial.candidate")} controls preload="none" src={audio} /></div>
      <button type="button" className={button + " border-[var(--color-accent)] font-semibold"} disabled={phase !== "ready"} onClick={() => run("adopt")}>{t("stressTrial.adopt")}</button>
    </>}
    </div>
    <button type="button" className={button} aria-label={t("uxdelivery.cancel")} disabled={phase === "saving"} onClick={() => phase === "failed" ? close() : run("cancel")}>
      {t("stressTrial.cancel")}
    </button>
  </>;
}
