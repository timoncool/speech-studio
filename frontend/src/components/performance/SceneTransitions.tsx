import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { ActingEditor } from "../../lib/performance/editor";
import type { Role } from "../../lib/performance/roleStyles";
import { actions, availability, sceneRequest, type Action, type Listing, type Mode, type Plan, type Target } from "../../lib/performance/sceneTransitions";

type Props = {
  editor: ActingEditor;
  role: Role;
  writingRef: { current: boolean };
  onClose: () => void;
};

export default function SceneTransitions({ editor, role, writingRef, onClose }: Props) {
  const { t } = useTranslation();
  const [chapter, setChapter] = useState<string | null>(null);
  const [listing, setListing] = useState<Listing>();
  const [target, setTarget] = useState<Target>();
  const [failed, setFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const live = useRef(false);
  useLayoutEffect(() => {
    live.current = true;
    return () => { live.current = false; };
  }, []);
  useEffect(() => {
    let current = true;
    sceneRequest(editor, { list: { role: role.character_id, chapter } }).then(result => {
      if (current && result && "chapters" in result) setListing(result);
    }).catch(() => { if (current) setFailed(true); });
    return () => { current = false; };
  }, [editor, role.character_id, chapter]);

  async function publish(command: { apply: { target: Target; plan_id: string; confirmed: true } }
    | { undo: NonNullable<Listing["undo"]> & { confirmed: true } }) {
    if (writingRef.current || failed) return;
    writingRef.current = true;
    setBusy(true);
    try {
      await sceneRequest(editor, command);
      if (live.current) onClose();
    } catch {
      writingRef.current = false;
      setBusy(false);
      setFailed(true);
    }
  }

  if (failed) return <p role="alert">{t("fk038.stale")}</p>;
  if (!listing) return <p role="status">{t("status.working")}</p>;
  const undo = listing.chapter === chapter && listing.undo;
  return <fieldset disabled={busy} className="grid gap-2 min-w-0">
    <p>{t("fk039.priority")}</p>
    <label>{t("speech.chapter")}
      <select value={chapter ?? ""} onChange={event => {
        setTarget(undefined);
        setChapter(event.target.value);
      }}>
        <option value="" disabled>{t("manner.none")}</option>
        {listing.chapters.map(c => <option key={c.id} value={c.id}>{c.title} · {c.id}</option>)}
      </select>
    </label>
    {!listing.chapters.length && <p>{t("fk039.inapplicable")}</p>}
    {listing.chapter !== chapter ? <p role="status">{t("status.working")}</p> : listing.scenes.map(scene =>
      <section key={scene.id} className="grid gap-1 border-t border-[var(--color-border)] pt-2">
        <h3>{scene.id} · {scene.first} – {scene.last} · {role.character_id} {scene.reset && t("fk039.reset")}</h3>
        {!scene.rows.length && <p>{t("fk039.inapplicable")}</p>}
        {scene.rows.map(row => {
          const reason = availability(editor, role.character_id, row);
          return <button key={row.block} type="button" disabled={reason !== null || !chapter}
            className="text-left aria-pressed:text-[var(--color-accent)] disabled:text-[var(--color-muted)]"
            aria-pressed={target?.block === row.block} onClick={() => {
              if (chapter && reason === null) setTarget({ chapter, role: role.character_id, scene: scene.id, block: row.block });
            }}>
            {row.block} · {row.state?.mood ?? t("manner.none")} {reason && t(`fk039.${reason}`)}
          </button>;
        })}
      </section>)}
    {target && <Preview key={JSON.stringify(target)} editor={editor} role={role} target={target} listing={listing}
      apply={plan_id => void publish({ apply: { target, plan_id, confirmed: true } })} />}
    {undo && <button type="button" onClick={() => void publish({ undo: { ...undo, confirmed: true } })}>
      {t("speech.undo")} · {undo.target.scene} · {undo.target.block}
    </button>}
  </fieldset>;
}

function Preview({ editor, role, target, listing, apply }: Pick<Props, "editor" | "role"> & {
  target: Target; listing: Listing; apply: (id: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const [mode, setMode] = useState("start");
  const [mood, setMood] = useState(Object.keys(role.moods)[0]);
  const [action, setAction] = useState<Action>("ask");
  const [strength, setStrength] = useState(0.5);
  const [steps, setSteps] = useState(1);
  const [plan, setPlan] = useState<Plan>();
  const [pending, setPending] = useState(false);
  const [failed, setFailed] = useState(false);
  const serial = useRef(0);
  useLayoutEffect(() => () => { serial.current++; }, []);
  function clear() {
    serial.current++;
    setPlan(undefined);
    setPending(false);
    setFailed(false);
  }
  async function preview(choice: Mode) {
    clear();
    const request = serial.current;
    setPending(true);
    try {
      const result = await sceneRequest(editor, { preview: { target, mode: choice } });
      if (request !== serial.current) return;
      if (!result || !("plan_id" in result)) throw Error("acting_response");
      const scene = listing.scenes.find(s => s.id === target.scene);
      if (result.plan_id !== null && result.rows.some(change => !scene?.rows.some(row =>
        row.block === change.block && availability(editor, target.role, row) === null))) throw Error("acting_response");
      setPlan(result);
    } catch {
      if (request === serial.current) setFailed(true);
    } finally {
      if (request === serial.current) setPending(false);
    }
  }
  const ready = mode !== "start" || mood && Number.isInteger(steps) && steps > 0 && strength > 0 && strength <= 1;
  const number = new Intl.NumberFormat(i18n.language);
  return <div className="grid gap-2">
    <h3>{target.chapter} · {target.scene} · {target.role} · {target.block}</h3>
    <div onChangeCapture={clear} className="grid gap-1">
      <select aria-label={t("fk039.title")} value={mode} onChange={event => setMode(event.target.value)}>
        {(["start", "reset", "carry"] as const).map(key => <option key={key} value={key}>{t(`fk039.${key}`)}</option>)}
      </select>
      {mode === "start" && <>
        {!mood && <p>{t("fk039.inapplicable")}</p>}
        <select aria-label={t("fk039.start")} value={mood} onChange={event => setMood(event.target.value)}>
          {Object.keys(role.moods).map(id => <option key={id}>{id}</option>)}
        </select>
        <select aria-label={t("fk039.action")} value={action} onChange={event => setAction(event.target.value as Action)}>
          {actions.map(key => <option key={key} value={key}>{t(`fk039.${key}`)}</option>)}
        </select>
        <label>{t("fk039.strength")}<input type="number" min={0} max={1} step="any" value={Number.isFinite(strength) ? strength : ""}
          onChange={event => setStrength(event.target.valueAsNumber)} /></label>
        <label>{t("fk039.steps")}<input type="number" min={1} value={Number.isFinite(steps) ? steps : ""}
          onChange={event => setSteps(event.target.valueAsNumber)} /></label>
      </>}
    </div>
    <button type="button" disabled={!ready} onClick={() => void preview(mode === "reset" || mode === "carry"
      ? mode : { start: { mood, action, strength, steps } })}>{t("manner.preview")}</button>
    <button type="button" onClick={() => void preview("suggest")}>{t("fk039.suggest")}</button>
    {pending && <p role="status">{t("status.working")}</p>}
    {failed && <p role="alert">{t("manner.failed")}</p>}
    {plan && (plan.plan_id === null ? <p role="status">{t(`fk039.${plan.reason}`)}</p> : <>
      {plan.rows.map(({ block, before, after }) => <p key={block}>
        {block} · {before.mood ?? t("manner.none")} → {after.mood ?? t("manner.none")} · {after.style ?? t("manner.none")}
        {after.step && <> · {t(`fk039.${after.step.action}`)} · {number.format(after.step.strength)} · {number.format(after.step.number)}/{number.format(after.step.steps)}</>}
        {after.origin === "proposed" && t("fk039.proposal")}
      </p>)}
      {plan.losses.map(([id, loss]) => <p key={id + loss}>{t("manner.losses")} · {id} · {loss === "mood" ? t("fk039.start") : t("fk039.title")}</p>)}
      <button type="button" onClick={() => apply(plan.plan_id)}>{t("recast.apply")}</button>
    </>)}
  </div>;
}
