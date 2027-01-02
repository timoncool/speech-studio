import Hint from "./Hint";
import { HuggingFaceToken } from "./cloud/CloudKeyTabs";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, Eye, EyeOff, X } from "lucide-react";
import { api, ApiError, type HfMirror, type ProxyKind, type ProxyMode, type ProxyProbe, type ProxySettings } from "../lib/api";

const KINDS: { id: ProxyKind; label: string }[] = [
  { id: "http", label: "HTTP" },
  { id: "https", label: "HTTPS" },
  { id: "socks5", label: "SOCKS5" },
  { id: "socks4", label: "SOCKS4" },
];

// Схема, которую сервер ставит адресу без схемы (dub_llm::net::ProxyKind::scheme). У адреса со схемой тип
// задаёт схема: выбор типа переписывает её, а при загрузке тип читается из неё.
const SCHEME: Record<ProxyKind, string> = { http: "http", https: "https", socks5: "socks5h", socks4: "socks4a" };
const SCHEME_RE = /^([a-z0-9]+):\/\//i;
const kindOfUrl = (address: string): ProxyKind | null => {
  const scheme = address.trim().match(SCHEME_RE)?.[1].toLowerCase();
  if (!scheme) return null;
  if (scheme.startsWith("socks5")) return "socks5";
  if (scheme.startsWith("socks4")) return "socks4";
  return scheme === "https" ? "https" : scheme === "http" ? "http" : null;
};

const tabCls = (on: boolean) =>
  `flex-1 px-2 py-1.5 rounded-md text-[12px] font-medium border transition-colors ${on ? "border-[var(--color-accent)] bg-[color-mix(in_oklab,var(--color-accent)_14%,transparent)] text-[var(--color-text)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"} disabled:opacity-40`;
const fieldCls = "flex-1 min-w-0 px-2 py-1 rounded-md bg-[var(--color-surface)] border border-[var(--color-border)] text-[12px] mono focus:border-[var(--color-accent)] outline-none disabled:opacity-60";
const buttonCls = "px-3 py-1 rounded-md bg-[var(--color-surface)] border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";

// Прокси для всего, что приложение берёт из интернета (закачка моделей, OpenRouter): как в Windows, свой или без
// прокси. Смена действует сразу, без перезапуска; свой перевод и локальный сервер в сети — всегда напрямую.
// Сервер отдаёт адрес без пароля и флаг «пароль задан»: пустое поле пароля при сохранении значит «оставить
// сохранённый». Адрес принимается в любой записи продавца прокси (host:port:логин:пароль и т.п.).
export default function ProxySection() {
  const { t } = useTranslation();
  const [loaded, setLoaded] = useState(false);
  const [hfMirror, setHfMirrorState] = useState<HfMirror>("official");
  const [hfBusy, setHfBusy] = useState(false);
  const [hfMsg, setHfMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [mode, setMode] = useState<ProxyMode>("system");
  const [kind, setKind] = useState<ProxyKind>("http");
  const [url, setUrl] = useState("");
  const [password, setPassword] = useState("");
  const [passwordSet, setPasswordSet] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [show, setShow] = useState(false);
  const [busy, setBusy] = useState<"save" | "test" | null>(null);
  const [probe, setProbe] = useState<ProxyProbe | null>(null);
  const revision = useRef(0);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const invalidate = () => {
    revision.current++;
    setBusy(null);
    setProbe(null);
    setMsg(null);
  };
  const apply = (s: ProxySettings) => {
    invalidate();
    setShow(false);
    setMode(s.mode); setKind(kindOfUrl(s.url) ?? s.kind); setUrl(s.url); setPasswordSet(s.password_set); setPassword(""); setProblem(s.problem); setLoaded(true);
  };
  useEffect(() => {
    api.proxySettings().then(apply).catch(() => setMsg({ ok: false, text: t("secrets.loadFailed", { detail: t("uxnetwork.requestFailed") }) }));
    api.hfMirror().then((s) => setHfMirrorState(s.hf_mirror)).catch(() => setHfMsg({ ok: false, text: t("secrets.loadFailed", { detail: t("uxnetwork.requestFailed") }) }));
  }, [t]);

  const pickHfMirror = async (next: HfMirror) => {
    if (next === hfMirror || hfBusy) return;
    setHfBusy(true); setHfMsg(null);
    try {
      const s = await api.setHfMirror(next);
      setHfMirrorState(s.hf_mirror);
      setHfMsg({ ok: true, text: s.applied ? t("secrets.hfMirrorSaved") : t("secrets.hfMirrorSavedEnv") });
    } catch { setHfMsg({ ok: false, text: t("secrets.hfMirrorSaveFailed", { detail: t("uxnetwork.requestFailed") }) }); }
    setHfBusy(false);
  };

  // Server diagnostics can include credentials embedded in a proxy address.
  const failure = (e: unknown, action: "save" | "test") => {
    if (e instanceof ApiError && e.code === "proxy_password_without_user") return t("secrets.proxyPasswordNeedsUser");
    if (e instanceof ApiError && e.code === "proxy_url_required") return t("secrets.proxyUrlRequired");
    if (e instanceof ApiError && e.code === "invalid_proxy_url") return t("uxnetwork.invalid");
    return t(action === "save" ? "secrets.proxySaveFailed" : "secrets.proxyTestFailed", { detail: t("uxnetwork.requestFailed") });
  };
  const save = async (form: Parameters<typeof api.saveProxy>[0]) => {
    setBusy("save"); setMsg(null); setProbe(null);
    try { apply(await api.saveProxy(form)); setMsg({ ok: true, text: t("secrets.proxySaved") }); }
    catch (e) { setMsg({ ok: false, text: failure(e, "save") }); }
    setBusy(null);
  };
  // «Как в Windows» и «Без прокси» сохраняются сразу; «Свой» — когда есть адрес (кнопкой «Сохранить»).
  const pickMode = (next: ProxyMode) => {
    if (next === mode) return;
    invalidate();
    if (next === "custom") { setMode(next); if (url.trim()) save({ mode: next, kind }); return; }
    save({ mode: next });
  };
  const pickKind = (next: ProxyKind) => {
    invalidate();
    setKind(next);
    setUrl((u) => (SCHEME_RE.test(u.trim()) ? u.trim().replace(SCHEME_RE, `${SCHEME[next]}://`) : u));
  };
  const saveCustom = () => {
    const form: Parameters<typeof api.saveProxy>[0] = { mode: "custom", kind, url: url.trim() };
    if (password.trim()) form.password = password.trim();
    save(form);
  };
  const test = async () => {
    const current = ++revision.current;
    setBusy("test"); setMsg(null); setProbe(null);
    try {
      const r = await api.proxyTest({
        mode, kind, url: mode === "custom" ? url.trim() : "",
        ...(mode === "custom" && password.trim() ? { password: password.trim() } : {}),
      });
      if (current !== revision.current) return;
      setProbe(r.error ? { ok: false, error: t("uxnetwork.invalid") } : r);
    } catch (e) {
      if (current !== revision.current) return;
      setProbe({ ok: false, error: failure(e, "test") });
    }
    setBusy(null);
  };
  const target = (name: string, ok: boolean | undefined) => (
    <div className="flex items-start gap-1.5 text-[11px]">
      {ok ? <Check size={13} className="mt-0.5 shrink-0 text-[var(--color-accent)]" /> : <X size={13} className="mt-0.5 shrink-0 text-[var(--color-warn)]" />}
      <span className="min-w-0">
        <span className="font-medium">{name}</span>{" "}
        <span className={ok ? "text-[var(--color-accent)]" : "text-[var(--color-warn)]"}>{ok ? t("secrets.proxyReachable") : t("secrets.proxyNotReachable")}</span>
      </span>
    </div>
  );
  const modes: { id: ProxyMode; label: string }[] = [
    { id: "system", label: t("secrets.proxyModeSystem") },
    { id: "custom", label: t("secrets.proxyModeCustom") },
    { id: "off", label: t("secrets.proxyModeOff") },
  ];
  return (
    <div className="px-2.5 py-2 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)] space-y-2">
      <div className="flex flex-wrap items-center gap-2">
        <div className="flex flex-1 basis-72 gap-1">
        {modes.map((m) => (
          <button key={m.id} aria-pressed={mode === m.id} disabled={!loaded || busy === "save"} onClick={() => pickMode(m.id)} className={tabCls(mode === m.id)}>{m.label}</button>
        ))}
        </div>
        <button onClick={test} disabled={!loaded || busy !== null || mode === "off" || (mode === "custom" && !url.trim())} className={buttonCls+" min-h-8 shrink-0"}>
          {busy === "test" ? t("uxnetwork.checking") : probe && !probe.ok ? t("uxnetwork.retry") : t("secrets.proxyTest")}
        </button>
      </div>
      <div className="flex items-center gap-1 text-xs text-muted">
        {mode === "system" ? t("secrets.proxyModeSystemHint") : mode === "off" ? t("secrets.proxyModeOffHint") : t("secrets.proxyModeCustomHint")}
        <Hint text={t("secrets.proxyNote")}/>
      </div>
      {mode === "custom" && (
        <>
          <div>
            <div className="text-[11px] text-[var(--color-muted)] mb-0.5">{t("secrets.proxyKind")}</div>
            <div className="flex flex-wrap gap-1">
              {KINDS.map((k) => <button key={k.id} aria-pressed={kind === k.id} disabled={!loaded || busy === "save"} onClick={() => pickKind(k.id)} className={tabCls(kind === k.id)}>{k.label}</button>)}
            </div>
          </div>
          <input type="text" data-mcp-secret value={url} disabled={!loaded || busy === "save"} onChange={(e) => { invalidate(); setUrl(e.target.value); }}
            placeholder={t("secrets.proxyUrlPlaceholder")} aria-label={t("secrets.proxyUrl")} autoComplete="off" spellCheck={false} className={`${fieldCls} w-full`} />
          <div className="flex gap-2">
            <input type={show ? "text" : "password"} data-mcp-secret value={password} disabled={!loaded || busy === "save"} onChange={(e) => { invalidate(); setPassword(e.target.value); }}
              placeholder={passwordSet ? t("secrets.proxyPasswordSaved") : t("secrets.proxyPasswordPlaceholder")} aria-label={t("secrets.proxyPassword")}
              autoComplete="new-password" className={fieldCls} />
            <button onClick={() => setShow((s) => !s)} aria-label={show ? t("secrets.hide") : t("secrets.show")} title={show ? t("secrets.hide") : t("secrets.show")}
              className="px-2 rounded-md border border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]">{show ? <EyeOff size={13} /> : <Eye size={13} />}</button>
          </div>
        </>
      )}
      <div className={mode==="custom" || probe ? "flex flex-wrap items-center gap-2":"sr-only"}>
        {mode === "custom" && (
          <button onClick={saveCustom} disabled={!loaded || busy !== null || !url.trim()} className={buttonCls}>{busy === "save" ? "…" : t("secrets.proxySave")}</button>
        )}
        <span role="status" className={`min-w-0 text-[11px] ${probe?.ok ? "text-[var(--color-accent)]" : "text-[var(--color-warn)]"}`}>
          {probe && (probe.error || (probe.ok ? t("uxnetwork.success") : t("uxnetwork.failed")))}
        </span>
      </div>
      {problem && mode === "custom" && <div className="text-[11px] text-[var(--color-warn)]">{t("secrets.proxyProblem", { detail: t("uxnetwork.invalid") })}</div>}
      {probe && !probe.error && (
        <div className="space-y-1">
          {target("Hugging Face", probe.hf)}
          {target("OpenRouter", probe.openrouter)}
        </div>
      )}
      {msg && <div className={`text-[11px] ${msg.ok ? "text-[var(--color-accent)]" : "text-[var(--color-warn)]"}`}>{msg.text}</div>}
      <div className="space-y-1 pt-1">
        <div className="text-[11px] text-[var(--color-muted)]">{t("secrets.hfMirrorTitle")}</div>
        <div className="flex gap-1">
          <button disabled={!loaded || hfBusy} onClick={() => void pickHfMirror("official")} className={tabCls(hfMirror === "official")}>{t("secrets.hfMirrorOfficial")}</button>
          <button disabled={!loaded || hfBusy} onClick={() => void pickHfMirror("mirror")} className={tabCls(hfMirror === "mirror")}>{t("secrets.hfMirrorMirror")}</button>
        </div>
        <div className="mono text-[10px] text-[var(--color-muted)] leading-snug">{t("secrets.hfMirrorHint")}</div>
        {hfMsg && <div className={`text-[11px] ${hfMsg.ok ? "text-[var(--color-accent)]" : "text-[var(--color-warn)]"}`}>{hfMsg.text}</div>}
      </div>
      <HuggingFaceToken mirror={hfMirror}/>
    </div>
  );
}
