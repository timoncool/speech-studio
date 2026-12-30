import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { speechApi, type Take } from "../../lib/speech";
import type { Preview, StressClient } from "../../lib/stressAudition";

export default function StressAuditionReview({ client, preview, choice, pid, take, close, reload }: {
  client: StressClient; preview: Preview; choice: string | number; pid: string; take: Take;
  close: () => void; reload: () => void;
}) {
  const { t } = useTranslation();
  const [audio, setAudio] = useState<string>();
  const [phase, setPhase] = useState<"preview" | "working" | "ready" | "failed" | "saving">("preview");
  const sequence = useRef(0);
  useEffect(() => () => { sequence.current++; }, []);
  const body = { preview_token: preview.preview_token };

  async function run(action: "render" | "cancel" | "adopt") {
    const id = ++sequence.current;
    setPhase(action === "render" ? "working" : "saving");
    try {
      let reply = await client.send(action, body);
      if (id !== sequence.current) return;
      if (action === "cancel") {
        if (reply.status !== "cancelled" && reply.status !== "cancelling") throw Error("cancel");
        close();
        return;
      }
      if (action === "adopt") {
        if (reply.status !== "adopted" || !Number.isSafeInteger(reply.take) || Number(reply.take) <= 0) throw Error("adopt");
        reload();
        return;
      }
      while (reply.status === "queued" || reply.status === "running") {
        await new Promise(resolve => setTimeout(resolve, 500));
        if (id !== sequence.current) return;
        reply = await client.send("status", body);
        if (id !== sequence.current) return;
      }
      const candidate = reply.candidate as { engine_text: string };
      if (reply.status !== "ready" || candidate.engine_text !== preview.engine_text) throw Error("candidate");
      const { audio } = await client.send("audio", body);
      if (id !== sequence.current) return;
      if (typeof audio !== "string" || !audio) throw Error("audio");
      setAudio("data:audio/flac;base64," + audio);
      setPhase("ready");
    } catch {
      if (id === sequence.current) setPhase("failed");
    }
  }

  return <>
    {typeof choice === "string" && <p>{t("stressTrial.requested")} {choice}</p>}
    {preview.lexical_hint && <p>{t("stressTrial.hint")} {preview.lexical_hint}</p>}
    <p className="whitespace-pre-wrap">{t("stressTrial.input")} {preview.engine_text}</p>
    {phase === "preview" && <button type="button" onClick={() => run("render")}>{t("stressTrial.render")}</button>}
    {(phase === "working" || phase === "saving") && <p role="status">{t("stressTrial.wait")}</p>}
    {phase === "failed" && <p role="alert">{t("stressTrial.rejected")}</p>}
    {audio && <>
      <label>{t("stressTrial.original")}<audio controls src={speechApi.takeUrl(pid, take.file)} /></label>
      <label>{t("stressTrial.candidate")}<audio controls src={audio} /></label>
      <button type="button" disabled={phase !== "ready"} onClick={() => run("adopt")}>{t("stressTrial.adopt")}</button>
    </>}
    <button type="button" disabled={phase === "saving"} onClick={() => phase === "failed" ? close() : run("cancel")}>
      {t("stressTrial.cancel")}
    </button>
  </>;
}
