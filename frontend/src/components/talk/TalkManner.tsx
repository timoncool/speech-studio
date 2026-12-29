import { useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ApiError, WINDOW_ID } from "../../lib/api";
import { ActingContext } from "../../lib/performance/editor";
import { roleMannerChoices, type SavedRoleManners } from "../../lib/performance/roleStyles";
import { talkApi, type LiveManner, type MannerScope, type PlayingRole, type TalkVoice } from "../../lib/talk";
import StyleEditor from "../performance/StyleEditor";
import RolePicker from "./RolePicker";

function matches(scope: MannerScope, role: PlayingRole | null) {
  return !!role?.performance && scope.windowId === WINDOW_ID && scope.roleId === role.id
    && scope.projectId === role.performance.projectId && scope.characterId === role.performance.characterId;
}

function usable(sample: SavedRoleManners["samples"][number]) {
  return sample.available && sample.storage === "project" && sample.availability === "available"
    && sample.consent && sample.purpose === "style" && Number.isSafeInteger(sample.rev) && sample.rev > 0;
}

const button = "rounded-md border border-[var(--color-border)] px-2 py-1 disabled:opacity-50";
type Props = { voice: TalkVoice; refresh: () => void };

export default function TalkManner({ voice, refresh }: Props) {
  const { t, i18n } = useTranslation();
  const [loaded, setLoaded] = useState<{ voice: TalkVoice; role: PlayingRole | null; failed?: boolean }>();
  useEffect(() => {
    let live = true;
    talkApi.roles(i18n.language).then(({ playing }) => {
      if (live) setLoaded({ voice, role: playing });
    }, () => {
      if (live) setLoaded({ voice, role: null, failed: true });
    });
    return () => { live = false; };
  }, [voice, i18n.language]);
  const { mannerScope: scope, savedRoleManners: saved } = voice;
  return <section className="space-y-2 text-[12px]">
    <RolePicker />
    {loaded?.voice === voice && (scope && saved && matches(scope, loaded.role) && saved.profile.id === scope.characterId
      ? <Selection scope={scope} saved={saved} voice={voice} refresh={refresh} />
      : <p role="alert">{t(!loaded.failed && voice.mannerReason === "missing_contract"
        ? "liveManner.missing_contract" : "liveManner.unavailable")}</p>)}
    <button type="button" className={button} onClick={refresh}>{t("liveManner.refresh")}</button>
  </section>;
}

function Selection({ scope, saved, voice, refresh }: Props & { scope: MannerScope; saved: SavedRoleManners }) {
  const { t, i18n } = useTranslation();
  const editor = useContext(ActingContext);
  const [editing, setEditing] = useState(false);
  const choices = roleMannerChoices(saved);
  const selected = voice.manner;
  const bound = selected && selected.roleId === scope.roleId && selected.characterId === scope.characterId
    ? choices.find(c => c.style && c.styleRev === selected.styleRev && c.mood === selected.mood) : undefined;
  const valid = bound && selected && selected.samples.every(ref => saved.samples.some(s =>
    s.id === ref.id && s.rev === ref.rev && s.purpose === ref.purpose && usable(s)));
  const [draft, setDraft] = useState<LiveManner | null>(valid ? selected : null);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<TalkVoice["mannerReason"]>();
  const current = useRef(false);
  useLayoutEffect(() => {
    current.current = true;
    return () => { current.current = false; };
  }, []);
  const revoked = selected?.samples.some(ref => saved.samples.some(s => s.id === ref.id && !s.consent));
  const reason = failure ?? voice.mannerReason ?? (revoked ? "missing_consent" : selected && !valid ? "stale_source" : undefined);
  const index = choices.findIndex(c => c.mood === draft?.mood && c.styleRev === draft?.styleRev);
  const save = async (value: LiveManner | null) => {
    if (busy) return;
    setBusy(true);
    const { engine, voice: name, params } = voice;
    const manner = value && {
      roleId: scope.roleId, characterId: scope.characterId, styleRev: value.styleRev, mood: value.mood,
      samples: value.samples.map(({ id, rev, purpose }) => ({ id, rev, purpose })),
    };
    const { roleId, characterId, projectId, revision, windowId } = scope;
    try {
      const reply = await talkApi.setVoice({ engine, voice: name, params, manner,
        mannerScope: { roleId, characterId, projectId, revision, windowId } });
      if (!current.current) return;
      const next = reply.manner;
      if (!reply.mannerScope || !Object.entries({ roleId, characterId, projectId, revision, windowId })
        .every(([key, expected]) => reply.mannerScope?.[key as keyof MannerScope] === expected)
        || (manner === null ? next !== null : !next || next.roleId !== roleId || next.characterId !== characterId
          || next.styleRev !== manner.styleRev || next.mood !== manner.mood || next.samples.length !== manner.samples.length
          || next.samples.some(({ id, rev, purpose }, i) => id !== manner.samples[i].id
            || rev !== manner.samples[i].rev || purpose !== manner.samples[i].purpose))) {
        setFailure("stale_source");
      } else refresh();
    } catch (error) {
      if (current.current) setFailure(error instanceof ApiError && (error.code === "missing_consent" || error.code === "stale_source")
        ? error.code : "unavailable");
    } finally {
      if (current.current) setBusy(false);
    }
  };
  return <fieldset disabled={busy} className="min-w-0 space-y-2">
    <legend>{t("liveManner.title")}</legend>
    <p role="status">{t("liveManner.saved")}: {valid ? bound?.style?.name : t("manner.none")}</p>
    <p className="text-[var(--color-muted)]">{t("liveManner.limit")}</p>
    {reason && <p role="alert" className="text-[var(--color-warn)]">{t(`liveManner.${reason}`)}</p>}
    <label className="block">{t("liveManner.mood")}
      <select className="w-full rounded-md bg-[var(--color-surface-2)] p-2" value={index}
        onChange={event => {
          const choice = choices[Number(event.target.value)];
          setDraft({ roleId: scope.roleId, characterId: scope.characterId, mood: choice.mood,
            styleRev: choice.styleRev, samples: [] });
        }}>
        <option value={-1} disabled>{t("manner.none")}</option>
        {choices.map(({ mood, style }, i) => <option value={i} key={i} disabled={!style}>
          {mood ?? t("liveManner.base")} · {style?.name ?? t("liveManner.unavailable")}
        </option>)}
      </select>
    </label>
    {choices.length === 0 && <p>{t("liveManner.missing_contract")}</p>}
    <fieldset disabled={!draft}>
      <legend>{t("liveManner.samples")}</legend>
      {saved.samples.length === 0 && <p>{t("liveManner.unavailable")}</p>}
      {saved.samples.map((sample, i) => {
        const { id, rev, purpose } = sample;
        return <label className="block wrap-anywhere" key={id}>
          <input type="checkbox" disabled={!usable(sample)}
            checked={!!draft?.samples.some(s => s.id === id && s.rev === rev)}
            onChange={event => {
              if (draft) setDraft({ ...draft, samples: event.target.checked
                ? [...draft.samples, { id, rev, purpose }] : draft.samples.filter(s => s.id !== id) });
            }} />
          {" "}{t("liveManner.source")} {/^[a-z0-9_-]+$/i.test(id) ? id : (i + 1).toLocaleString(i18n.language)}
          {" · "}{sample.sampleLang} · {rev.toLocaleString(i18n.language)}
          {!usable(sample) && <> · {t(sample.consent ? "liveManner.unavailable" : "liveManner.missing_consent")}</>}
        </label>;
      })}
    </fieldset>
    <div className="flex flex-wrap gap-2">
      <button type="button" className={button} disabled={!draft} onClick={() => void save(draft)}>{t("liveManner.save")}</button>
      <button type="button" className={button} disabled={!selected && !voice.mannerReason} onClick={() => void save(null)}>{t("liveManner.clear")}</button>
      {editor?.pid === scope.projectId && editor.revision === scope.revision && editor.style?.current() && draft &&
        <button type="button" className={button} onClick={() => setEditing(true)}>{t("manner.title")}</button>}
    </div>
    {editing && draft && editor?.pid === scope.projectId && editor.revision === scope.revision && editor.style?.current() &&
      <StyleEditor target={{ character_id: scope.characterId, target: draft.mood
        ? { mood: { mood_id: draft.mood, name: draft.mood } } : "default" }} onClose={refresh} />}
  </fieldset>;
}
