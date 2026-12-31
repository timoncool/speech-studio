import { useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, Copy } from "lucide-react";
import { api, ApiError } from "../lib/api";
import { useEscapeLayer } from "../lib/escape";
import ConfirmDialog from "./ConfirmDialog";
import FieldDictation from "./FieldDictation";
import { byPerson, PERSON_ONLY } from "../lib/person";
import {
  CLAUDE, claudeCommand, clientConfig, clients, customProfiles, parseDraft, profileJson, profileUrl,
  readProfiles, replaceProfiles, type Client, type Profiles,
} from "../lib/mcpProfiles";

const button = "inline-flex items-center gap-1 rounded-md px-2 py-1 border border-[var(--color-border)] hover:border-[var(--color-accent)] disabled:opacity-50";
const field = "block min-w-0 w-full bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1";
const warning = "text-[var(--color-warn)]";

function CopyField({ label, value }: { label: string; value: string }) {
  const { t } = useTranslation();
  const [result, setResult] = useState<"copied" | "failed" | null>(null);
  const [copying, setCopying] = useState(false);
  useEffect(() => {
    if (result !== "copied") return;
    const timer = window.setTimeout(() => setResult(null), 1500);
    return () => window.clearTimeout(timer);
  }, [result]);
  const copy = async () => {
    setResult(null);
    setCopying(true);
    try {
      await navigator.clipboard.writeText(value);
      setResult("copied");
    } catch {
      setResult("failed");
    } finally {
      setCopying(false);
    }
  };
  return (
    <div className="min-w-0 space-y-1">
      <div className="flex flex-wrap items-center justify-between gap-1">
        <span>{label}</span>
        <button type="button" className={button} disabled={copying} onClick={copy} aria-label={t("mcpProfiles.copy", { label })}>
          {result === "copied" ? <Check size={12} /> : <Copy size={12} />}
          <span aria-live="polite">{result === "copied" ? t("agent.copied") : t("agent.copy")}</span>
        </button>
      </div>
      {result === "failed" && <p role="alert" className={warning}>{t("mcpProfiles.clipboard")}</p>}
      <pre tabIndex={0} aria-label={label} className={`${field} mono max-h-48 overflow-auto whitespace-pre-wrap break-all`}>{value}</pre>
    </div>
  );
}

function Connection({ data, ready }: { data: Profiles | null; ready: boolean }) {
  const { t } = useTranslation();
  const [client, setClient] = useState<Client>("claude");
  const [selected, setSelected] = useState("");
  const profile = data?.profiles.find(p => p.id === (selected || data.default));
  const missing = selected !== "" && !profile;
  const url = profileUrl(api.mcpUrl(), selected);
  const config = clientConfig(client, url, profile, ready ? data : null);
  const label = t(`mcpProfiles.${client}`);
  return (
    <div className="space-y-2">
      <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
        <label className="min-w-0">{t("mcpProfiles.target")}
          <select className={field} value={selected} onChange={e => setSelected(e.target.value)}>
            <option value="">{t("mcpProfiles.follow")}</option>
            {missing && <option disabled value={selected}>{selected}</option>}
            {data?.profiles.map(p => <option key={p.id}>{p.id}</option>)}
          </select>
        </label>
        <label className="min-w-0">{t("mcpProfiles.client")}
          <select className={field} value={client} onChange={e => setClient(e.target.value as Client)}>
            {clients.map(key => <option key={key} value={key}>{t(`mcpProfiles.${key}`)}</option>)}
          </select>
        </label>
      </div>
      {missing ? <p role="alert" className={warning}>{t("mcpProfiles.missing")}</p> : <>
        {config !== null
          ? <CopyField key={`${client}:${config}`} label={label} value={config} />
          : <p role="alert" className={warning}>{t("mcpProfiles.noRules")}</p>}
        <CopyField key={url} label={t("agent.address")} value={url} />
        {client === "claude" && <CopyField key={`cli:${url}`} label={t("mcpProfiles.cli", { client: CLAUDE })} value={claudeCommand(url)} />}
      </>}
    </div>
  );
}

type Draft = { original: string | null; before: string; text: string };
type Failure = "unavailable" | "conflict" | "rejected" | "corrupt";
type Replacement = Parameters<typeof replaceProfiles>[0];
type Confirmation = {
  action: "remove" | "reset" | "save";
  body: Replacement;
  next: string;
  message: string;
};

export default function McpProfiles() {
  const { t, i18n } = useTranslation();
  const [data, setData] = useState<Profiles | null>(null);
  const [busy, setBusy] = useState(true);
  const [refresh, setRefresh] = useState(0);
  const [failure, setFailure] = useState<Failure | null>(null);
  const [damaged, setDamaged] = useState<string | null>(null);
  const [viewed, setViewed] = useState("");
  const [draft, setDraft] = useState<Draft | null>(null);
  const [pending, setPending] = useState<Confirmation | null>(null);
  const writing = useRef(false);
  const [invalid, setInvalid] = useState(false);
  const editor = useRef<HTMLTextAreaElement>(null);
  const validationId = useId();
  const draftId = useId();
  useEscapeLayer(() => {
    if (!busy && !pending) setDraft(null);
  }, draft !== null, false);

  useEffect(() => {
    let active = true;
    readProfiles().then(result => {
      if (!active) return;
      setData(result);
      setFailure(null);
      setDamaged(null);
      setBusy(false);
    }, (error: unknown) => {
      if (!active) return;
      const corrupt = error instanceof ApiError && error.code === "profiles_invalid";
      const revision = corrupt && error.args.revision;
      setDamaged(typeof revision === "string" && revision ? revision : null);
      setFailure(corrupt ? "corrupt" : "unavailable");
      setBusy(false);
    });
    return () => { active = false; };
  }, [refresh]);

  const current = data?.profiles.find(p => p.id === (viewed || data.default));
  const original = data?.profiles.find(p => p.id === draft?.original);
  const changed = draft?.original && (!original || profileJson(original) !== draft.before);
  const parsed = data && draft && parseDraft(draft.text, data, draft.original);
  const ready = !busy && (!failure || failure === "rejected");
  const number = new Intl.NumberFormat(i18n.language);

  const write = async (body: Replacement, next: string) => {
    if (busy || writing.current || body.revision !== (damaged ?? data?.revision)) return;
    writing.current = true;
    setPending(null);
    setBusy(true);
    try {
      const result = await replaceProfiles(body);
      setData(result);
      setViewed(previous => previous === viewed ? next : previous);
      setDraft(null);
      setDamaged(null);
      setFailure(null);
    } catch (error) {
      if (error instanceof ApiError && error.code === "invalid_profile") {
        setFailure("rejected");
        editor.current?.focus();
      } else {
        setFailure(error instanceof ApiError && error.code === "profiles_changed" ? "conflict" : "unavailable");
        setDamaged(null);
      }
    } finally {
      writing.current = false;
      setBusy(false);
    }
  };

  const editDraft = (text: string) => {
    if (!draft) return;
    setPending(null);
    setDraft({ ...draft, text });
  };

  const save = () => {
    if (!data || !draft || !parsed) return;
    if (typeof parsed === "string") {
      setInvalid(true);
      editor.current?.focus();
      return;
    }
    const custom = customProfiles(data).filter(p => p.id !== draft.original);
    custom.push(parsed);
    const body = { revision: data.revision, default: data.default, custom };
    if (changed) {
      setPending({ action: "save", body, next: parsed.id, message: t("mcpProfiles.overwrite") });
    } else {
      void write(body, parsed.id);
    }
  };

  const reset = () => {
    const revision = damaged ?? data?.revision;
    if (revision) setPending({
      action: "reset", body: { revision, default: "full", custom: [] }, next: "full",
      message: t("mcpProfiles.confirmReset"),
    });
  };

  return (
    <section className="min-w-0 space-y-2 text-[11px] [overflow-wrap:anywhere]" aria-label={t("mcpProfiles.title")}>
      {pending && <ConfirmDialog
        title={t("mcpProfiles.title")} message={pending.message} danger
        confirmLabel={t(`mcpProfiles.${pending.action}`)}
        disabled={busy || pending.body.revision !== (damaged ?? data?.revision)}
        onCancel={() => setPending(null)}
        onConfirm={() => write(pending.body, pending.next)}
      />}
      <div inert={pending !== null} className="space-y-2">
        <p className="text-[var(--color-muted)]">{t("mcpProfiles.limits")}</p>
        <Connection data={data} ready={ready} />
        <div className="flex flex-wrap items-center gap-2 border-t border-[var(--color-border)] pt-2">
          <h3 className="font-semibold text-[12px]">{t("mcpProfiles.title")}</h3>
          {data && <span>{t("mcpProfiles.default", { id: data.default })}</span>}
          <button type="button" className={button} disabled={busy || !!pending} onClick={() => {
            setBusy(true);
            setRefresh(n => n + 1);
          }}>{t("mcpProfiles.reload")}</button>
          {(damaged || (data && ready && !draft)) &&
            <button type="button" className={button} disabled={busy} onClick={reset}>{t("mcpProfiles.reset")}</button>}
        </div>
        {busy && <p role="status">{t("mcpProfiles.busy")}</p>}
        {failure && <p role="alert" className={warning}>{t(`mcpProfiles.${failure}`)}</p>}
        {data && !draft && <>
          <label className="block">{t("mcpProfiles.view")}
            <select className={field} value={viewed || data.default} onChange={e => {
              setPending(null);
              setViewed(e.target.value);
            }}>
              {!current && <option disabled value={viewed}>{viewed}</option>}
              {data.profiles.map(p => <option key={p.id}>{p.id}</option>)}
            </select>
          </label>
          {current ? <>
            <details>
              <summary className="cursor-pointer">{t("mcpProfiles.sizes", {
                tools: number.format(current.tools.length), instructions: number.format(current.instruction_bytes),
                schemas: number.format(current.schema_bytes),
              })}</summary>
              <pre className={`${field} mono max-h-52 overflow-auto whitespace-pre-wrap`} tabIndex={0}>{profileJson(current)}</pre>
            </details>
            <div className="flex flex-wrap gap-1">
              <button type="button" className={button} disabled={!ready} onClick={() => {
                const copy = current.base === null;
                setDraft({ original: copy ? null : current.id, before: profileJson(current), text: profileJson(current, copy) });
                setInvalid(false);
              }}>{t(current.base === null ? "mcpProfiles.clone" : "mcpProfiles.edit")}</button>
              {current.id !== data.default && <button type="button" className={button} disabled={!ready}
                onClick={() => void write({ revision: data.revision, default: current.id, custom: customProfiles(data) }, current.id)}>
                {t("mcpProfiles.makeDefault")}
              </button>}
              {current.base !== null && (current.id === data.default
                ? <span>{t("mcpProfiles.protected")}</span>
                : <button type="button" className={button} disabled={!ready} onClick={() => {
                  const custom = customProfiles(data).filter(p => p.id !== current.id);
                  setPending({
                    action: "remove", body: { revision: data.revision, default: data.default, custom }, next: "",
                    message: t("mcpProfiles.confirmDelete", { id: current.id }),
                  });
                }}>{t("mcpProfiles.remove")}</button>)}
            </div>
          </> : <p role="alert" className={warning}>{t("mcpProfiles.missing")}</p>}
        </>}
        {data && draft && <>
          {changed && <div className={warning} role="alert">
            {t("mcpProfiles.changed")}
            {original && <pre className={`${field} max-h-40 overflow-auto whitespace-pre-wrap`} tabIndex={0}>{profileJson(original)}</pre>}
          </div>}
          <details>
            <summary className="cursor-pointer">{t("mcpProfiles.available")}</summary>
            <p className="mono">{data.available.filter(name => name !== "studio_batch").join(", ")}</p>
          </details>
          <label className="block" htmlFor={draftId}>{t("mcpProfiles.draft")}</label>
          <div className="dictation-field mt-1">
            <textarea id={draftId} autoFocus ref={editor} className={`${field} mono`} rows={9} spellCheck={false} readOnly={busy}
              aria-invalid={invalid && typeof parsed === "string"} aria-describedby={validationId}
              value={draft.text} onChange={e => editDraft(e.target.value)} />
          <span {...PERSON_ONLY} className="contents" onClickCapture={event => { if (!byPerson(event)) event.stopPropagation(); }}>
            <FieldDictation inset area={editor} value={draft.text} onChange={editDraft}
              targetKey={JSON.stringify([data.revision, draft.original])} disabled={busy || !!pending} />
          </span>
          </div>
          <div id={validationId} role="alert" className={warning}>
            {invalid && typeof parsed === "string" && t(`mcpProfiles.${parsed}`)}
          </div>
          <div className="flex flex-wrap gap-1">
            <button type="button" className={button} disabled={!ready} onClick={save}>{t("mcpProfiles.save")}</button>
            <button type="button" className={button} disabled={busy} onClick={() => setDraft(null)}>{t("common.cancel")}</button>
          </div>
        </>}
      </div>
    </section>
  );
}
