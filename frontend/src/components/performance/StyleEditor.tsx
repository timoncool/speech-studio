import { useContext, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ActingContext, type ActingEditor } from "../../lib/performance/editor";
import { checkedCatalog, parameters, requestStyle, type Catalog, type Preview, type Proposal, type StyleProvider, type StyleTarget } from "../../lib/performance/roleStyles";
import { useEscapeLayer } from "../../lib/escape";
import RoleMannerCopy from "./RoleMannerCopy";
import SceneTransitions from "./SceneTransitions";
import ActingAudition from "./ActingAudition";
import { StyleUndoControl } from "./StyleUndoNotice";

type Props = { target: StyleTarget; onClose: () => void };

function readAxis(axis: string, text: string) {
  const decimal = text.trim().replace(",", ".").replace(/^−/, "-");
  if (!/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i.test(decimal)) return null;
  const value = Number(decimal);
  if (!Number.isFinite(value) || (value === 0 && /[1-9]/.test(decimal.split(/e/i)[0]))) return null;
  return value < 0 && (axis === "contrast_db" || axis === "span_st") ? null : value;
}

export default function StyleEditor({ target, onClose }: Props) {
  const editor = useContext(ActingContext);
  return <Dialog key={JSON.stringify([editor?.pid, editor?.revision, target])} editor={editor} target={target} onClose={onClose} />;
}

function Dialog({ editor, target, onClose }: Props & { editor: ActingEditor | null }) {
  const { t } = useTranslation();
  const dialog = useRef<HTMLDivElement>(null);
  const writingRef = useRef(false);
  const close = () => { if (!writingRef.current) onClose(); };
  useEscapeLayer(close, true, true, dialog);
  useLayoutEffect(() => { dialog.current?.focus(); }, []);
  const [loaded, setLoaded] = useState<{ editor: ActingEditor; catalog: Catalog }>();
  const [scenes, setScenes] = useState(false);
  const [audition, setAudition] = useState(false);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!editor?.style) return;
    let live = true;
    requestStyle(editor.style, editor.revision, "list").then(reply => {
      if (live) setLoaded({ editor, catalog: checkedCatalog(reply) });
    }).catch(() => { if (live) setFailed(true); });
    return () => { live = false; };
  }, [editor]);
  const catalog = loaded && loaded.editor === editor ? loaded.catalog : undefined;
  const role = catalog?.roles.find(row => row.character_id === target.character_id);
  const destination = target.target;
  const block = destination !== "default" && "block" in destination ? editor?.scopes.get(destination.block.block_id) : undefined;
  const binding = destination === "default" ? role?.default : "mood" in destination
    ? role && Object.hasOwn(role.moods, destination.mood.mood_id) ? role.moods[destination.mood.mood_id] : undefined
    : block?.role === role?.character_id && block && block.source !== "off" ? block.styleRevision ?? role?.default : undefined;
  return <div className="fixed inset-0 z-[70] grid place-items-center glass-scrim">
    <div ref={dialog} role="dialog" aria-modal="true" aria-label={t("manner.title")} tabIndex={-1}
      className="glass-panel w-[min(94vw,560px)] max-h-[90vh] overflow-auto overscroll-contain wrap-anywhere rounded-xl p-4 space-y-3 text-sm"
      onKeyDown={event => event.stopPropagation()}>
      <h2>{t("manner.title")} · {target.character_id}</h2>
      {!editor?.style || failed ? <p role="alert">{t("manner.failed")}</p>
        : !catalog ? <p role="status">{t("status.working")}</p>
        : !role || binding === undefined ? <p role="alert">{t("manner.failed")}</p>
        : <>
          <p>{destination === "default" ? t("manner.base") : "mood" in destination ? destination.mood.name : destination.block.block_id}
            {binding && <> · {catalog.styles.find(style => style.style_rev === binding)?.name}</>}
            {" · "}{block && !block.styleRevision ? t("manner.inherited") : t("manner.direct")} · {binding ?? t("manner.none")}</p>
          {"scene_transitions" in catalog && catalog.scene_transitions === true &&
            <button type="button" aria-pressed={scenes} onClick={() => {
              if (!writingRef.current) { setAudition(false); setScenes(!scenes); }
            }}>
              {t("fk039.title")}
            </button>}
          {block?.audition && <button type="button" className="mx-2" aria-pressed={audition}
            onClick={() => { if (!writingRef.current) { setScenes(false); setAudition(!audition); } }}>
            {t("fk040.title")}
          </button>}
          {audition && block?.audition && <ActingAudition driver={block.audition} writing={writingRef} onClose={onClose} />}
          <div hidden={scenes || audition}>
            {catalog.undo_operation && <StyleUndoControl key={catalog.undo_operation}
              provider={editor.style} revision={catalog.rev} id={catalog.undo_operation}
              writingRef={writingRef} onClose={onClose} />}
            <Draft provider={editor.style} catalog={catalog} target={target} binding={binding}
              onClose={onClose} writingRef={writingRef} />
          </div>
          {scenes && <SceneTransitions editor={editor} role={role} writingRef={writingRef} onClose={onClose} />}
        </>}
      <button type="button" onClick={close}>{t("common.cancel")}</button>
    </div>
  </div>;
}

function Draft({ provider, catalog, target, binding, writingRef, onClose }: Props & {
  provider: StyleProvider; catalog: Catalog; binding: string | null; writingRef: { current: boolean };
}) {
  const { t, i18n } = useTranslation();
  const fieldId = useId();
  const [inputs, setInputs] = useState<Record<string, string>>({});
  const comma = (1.1).toLocaleString(i18n.language).includes(",");
  const axes = {
    contrast_db: [t("styleAxes.dynamics"), t("styleAxes.dynamicsHint")],
    span_st: [t("styleAxes.range"), t("styleAxes.rangeHint")],
    final_st_per_s: [t("styleAxes.ending"), t("styleAxes.endingHint")],
  };
  function describe(axis: string) {
    return Object.hasOwn(axes, axis) ? axes[axis as keyof typeof axes] : [axis];
  }
  function readable(message: string) {
    return message.replace(/contrast_db|span_st|final_st_per_s/g, axis => describe(axis)[0]);
  }
  const styles = provider.styles.filter(style => style.purpose === "style" && catalog.styles.some(row =>
    row.style_rev === `${style.id}@${style.rev}` && row.axes.length === Object.keys(style.features).length
    && row.axes.every(axis => Object.hasOwn(style.features, axis))));
  const current = styles.find(style => `${style.id}@${style.rev}` === binding);
  const [proposal, setProposal] = useState<Proposal | null>(() => current && binding
    ? { ...target, style_rev: binding, change: { edit: parameters(current) } } : null);
  const [plan, setPlan] = useState<Preview>();
  const [confirmed, setConfirmed] = useState(false);
  const [losses, setLosses] = useState(false);
  const [failed, setFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const generation = useRef(0);
  useLayoutEffect(() => () => { generation.current++; }, []);
  function reset() {
    setConfirmed(false);
    setLosses(false);
    setPlan(undefined);
    setFailed(false);
    return ++generation.current;
  }
  function change(next: Proposal) {
    reset();
    setInputs({});
    setProposal(next);
  }
  function patched(next: { name: string; axes: Record<string, number> }): Proposal {
    return proposal && proposal.change !== "bind" && "copy" in proposal.change
      ? { ...proposal, change: { copy: next } }
      : { ...proposal!, change: { edit: next } };
  }
  const draft = proposal && proposal.change !== "bind" ? "copy" in proposal.change ? proposal.change.copy : proposal.change.edit : null;
  const fields = draft && Object.entries(draft.axes).map(([axis, value]) => {
    const initial = Number.isFinite(value) ? String(value) : "";
    const text = Object.hasOwn(inputs, axis) ? inputs[axis] : comma ? initial.replace(".", ",") : initial;
    return { axis, text, invalid: readAxis(axis, text) === null };
  });
  const invalid = !!draft && (!draft.name.trim() || fields?.some(field => field.invalid));
  async function preview() {
    if (!proposal || invalid || writingRef.current) return;
    const token = reset();
    try {
      const reply = await requestStyle(provider, catalog.rev, { preview: proposal }) as Preview;
      if (token !== generation.current) return;
      if (reply.proposal.character_id !== target.character_id || reply.proposal.style_rev !== proposal.style_rev
        || !Array.isArray(reply.scope.changed) || !Array.isArray(reply.losses)) throw Error("acting_response");
      setPlan(reply);
    } catch {
      if (generation.current === token) setFailed(true);
    }
  }
  const ready = plan?.plan_id && !plan.scope.constraints.length && confirmed && (!plan.losses.length || losses);
  async function apply() {
    if (!ready || !plan?.plan_id || writingRef.current) return;
    writingRef.current = true;
    setBusy(true);
    const token = reset();
    try {
      await requestStyle(provider, catalog.rev, { apply: {
        plan_id: plan.plan_id, changed: plan.scope.changed, losses: plan.losses, confirmed: true,
      } });
      if (token === generation.current) onClose();
    } catch {
      writingRef.current = false;
      setBusy(false);
      setFailed(true);
    }
  }
  const selected = catalog.styles.find(row => row.style_rev === proposal?.style_rev);
  return <fieldset disabled={busy} className="min-w-0 grid gap-2">
    <RoleMannerCopy roles={catalog.roles} styles={styles} onCopy={copy => change({ ...target, ...copy })} />
    <label>{t("manner.direct")}
      <select className="w-full" value={proposal?.change === "bind" ? proposal.style_rev : ""}
        onChange={event => change({ ...target, style_rev: event.target.value, change: "bind" })}>
        <option value="" disabled>{t("manner.none")}</option>
        {catalog.styles.map(style => <option key={style.style_rev} value={style.style_rev}>{style.name} · {style.style_rev} · {style.sample_lang}</option>)}
      </select>
    </label>
    {proposal && <p>{selected?.name} · {proposal.style_rev} · {t("styleAxes.target")}</p>}
    {selected && !selected.axes.length && <p>{t("styleAxes.empty")}</p>}
    {selected && !draft && <ul>{selected.axes.map(axis => {
      const [label, hint] = describe(axis);
      return <li key={axis}>{label} <small>{hint}</small></li>;
    })}</ul>}
    {proposal && draft && <>
      <label>{t("manner.name")}<input className="w-full min-w-0" value={draft.name} onChange={event => {
        const next = { ...draft, name: event.target.value };
        reset();
        setProposal(patched(next));
      }} /></label>
      {fields?.map(({ axis, text, invalid }, index) => {
        const [label, hint] = describe(axis);
        const id = fieldId + index;
        return <div key={axis} className="min-w-0">
          <label htmlFor={id}>{label}</label>
          <input id={id} className="w-full min-w-0" type="text" inputMode="decimal" required
            aria-invalid={invalid} aria-describedby={id + "-help"} value={text} onChange={event => {
              reset();
              const raw = event.target.value;
              setInputs(previous => ({ ...previous, [axis]: raw }));
              const value = readAxis(axis, raw);
              if (value !== null) setProposal(patched({ ...draft, axes: { ...draft.axes, [axis]: value } }));
            }} />
          <div id={id + "-help"} className="text-xs">{hint}
            {invalid && <p role="alert">{axis === "contrast_db" || axis === "span_st"
              ? t("styleAxes.nonnegative") : t("styleAxes.invalid")}</p>}
          </div>
        </div>;
      })}
    </>}
    <button type="button" disabled={!proposal || invalid}
      onClick={preview}>{t("manner.preview")}</button>
    {failed && <p role="alert">{t("manner.failed")}</p>}
    {plan && <>
      {(["changed", "skipped", "protected"] as const).map(group => <section key={group}>
        <h3>{t(`manner.${group}`)}</h3>
        {plan.scope[group].map(id => <p key={id}>{[id, plan.scope.sources[id], plan.scope.reasons[id] && readable(plan.scope.reasons[id]),
          plan.scope.languages[id]?.textLang.effective, plan.scope.languages[id]?.speechLang.effective,
          plan.diagnostics[id]?.constraints.map(readable).join(", ")].filter(Boolean).join(" · ")}</p>)}
      </section>)}
      <p>{plan.scope.constraints.map(readable).join(", ")}</p>
      {plan.frozen.length > 0 && <p>{t("manner.frozen")} · {plan.frozen.join(", ")}</p>}
      <label><input type="checkbox" checked={confirmed} onChange={event => setConfirmed(event.target.checked)} />{t("manner.confirm")}</label>
      {plan.losses.length > 0 && <label><input type="checkbox" checked={losses} onChange={event => setLosses(event.target.checked)} />
        {t("manner.losses")} · {plan.losses.map(readable).join(", ")}</label>}
      <button type="button" disabled={!ready} onClick={apply}>{t("recast.apply")}</button>
    </>}
  </fieldset>;
}
