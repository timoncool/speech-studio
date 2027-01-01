import { act, createRef, useState } from "react";
import { afterEach, beforeEach, expect, it, onTestFinished, vi } from "vitest";
import AssistantPanel from "../src/components/AssistantPanel";
import McpProfiles from "../src/components/McpProfiles";
import { PROJECT_KEY, requestOpen, useOpenProject } from "../src/lib/openProject";
import { useStore } from "../src/store";
import FormFields from "../src/components/cloud/FormFields";
import ProblemReportDialog from "../src/components/settings/ProblemReportDialog";
import * as chat from "../src/lib/chat";
import { BASE } from "../src/lib/api";
import FieldDictation from "../src/components/FieldDictation";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";
const TEST_PROFILE = "fixture-voice";
import * as person from "../src/lib/person";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key, language: "ru" } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string, args?: { language?: string }) =>
  key === "dictationTinyAsr.choose" ? key + " " + args?.language : key, i18n: { language: "ru" } }) }));

const reply = (body: unknown) => new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });
const reads = new Map<string, Response | Promise<Response>>();
const dictation = vi.fn(async (op: string) => {
  switch (op) {
    case "start": return reply({ session: "local" });
    case "finish": return reply({ final: true, text: "новый текст" });
    case "cancel": return reply({ ok: true });
    default: throw new Error(op);
  }
});

function expectAgent() {
  reads.set("/setup/status", reply({ engine_capabilities: { schema: 1, routes: [
    { route_id: "haru", model: TEST_PROFILE, task: "duplex", engine: "audio.cpp", mode: "duplex", packages: [] },
  ] } }));
  reads.set("/chat/models", reply({ assistant: "agent", agent_connected: true, agent_polling: true,
    models: [], has_key: false, default: null }));
}

function assistantComposer(container: HTMLElement) {
  expect(container.textContent).toContain("haru.install");
  expect(chat.useChatStore.getState().recipient).toBe("agent");
  return container.querySelector<HTMLTextAreaElement>('form textarea[aria-label="chat.placeholder"]')!;
}

beforeEach(() => {
  vi.useFakeTimers();
  reads.clear();
  dictation.mockReset();
  const unexpected: string[] = [];
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const method = init.method ?? "GET";
    const path = url.slice(BASE.length);
    if (url.startsWith(BASE) && method === "GET" && init.body == null && reads.has(path)) {
      const response = reads.get(path)!;
      reads.delete(path);
      return response;
    }
    unexpected.push(method + " " + url);
    if (url === BASE + "/record/dictation" && method === "POST" && typeof init.body === "string") {
      const body = JSON.parse(init.body);
      expect.soft(["start", "finish", "cancel"]).toContain(body.op);
      expect.soft(body).toEqual(body.op === "start"
        ? { op: "start", lang: "auto", names: [] }
        : { op: body.op, session: "local" });
      unexpected.pop();
      return dictation(body.op);
    }
    throw new Error(method + " " + url);
  });
  onTestFinished(() => {
    expect(unexpected).toEqual([]);
    expect([...reads.keys()]).toEqual([]);
  });
  vi.stubGlobal("__APP_VERSION__", "1.0.0");
  vi.stubGlobal("visualViewport", null);
  vi.spyOn(person, "byPerson").mockReturnValue(true);
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const click = (button: HTMLButtonElement) => act(async () => button.click());
const microphones = (container: HTMLElement) =>
  container.querySelectorAll<HTMLButtonElement>('button[aria-label="fieldDictation.start"]');

function mockNativeInsertion(area: HTMLTextAreaElement) {
  const insert = vi.fn((command: string, _show: boolean, phrase: string) => {
    expect(command).toBe("insertText");
    expect(document.activeElement).toBe(area);
    area.setRangeText(phrase, area.selectionStart, area.selectionEnd, "end");
    area.dispatchEvent(new Event("input", { bubbles: true }));
    return true;
  });
  for (const [name, value] of Object.entries({ queryCommandSupported: () => true, execCommand: insert })) {
    const original = Object.getOwnPropertyDescriptor(document, name);
    Object.defineProperty(document, name, { configurable: true, value });
    onTestFinished(() => {
      if (original) Object.defineProperty(document, name, original);
      else Reflect.deleteProperty(document, name);
    });
  }
  return insert;
}

async function dictate(container: HTMLElement, area: HTMLTextAreaElement) {
  const insert = mockNativeInsertion(area);
  const mic = microphones(container)[0];
  await click(mic);
  expect(mic.getAttribute("aria-label"), container.textContent!).toBe("fieldDictation.finish");
  expect(container.querySelector('button[aria-label="idea15.cancel"]')).toBeNull();
  expect(mic.closest("[data-person-only]")).not.toBeNull();
  vi.mocked(person.byPerson).mockReturnValueOnce(false);
  await click(mic);
  expect(dictation).toHaveBeenCalledTimes(1);
  await click(mic);
  expect(dictation.mock.calls).toEqual([["start"], ["finish"]]);
  expect(insert, container.textContent!).toHaveBeenCalledTimes(1);
}

it("discards a delayed finish when the assistant switches recipient with an empty draft", async () => {
  expectAgent();
  const { container } = await mount(<AssistantPanel onClose={vi.fn()} />);
  const area = assistantComposer(container);
  const insert = mockNativeInsertion(area);
  area.focus();
  const mic = microphones(area.form!)[0];
  await click(mic);
  expect(mic.getAttribute("aria-label")).toBe("fieldDictation.finish");
  let finish!: (response: Response) => void;
  dictation.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await click(mic);
  reads.set("/chat/models", reply({ assistant: "openrouter", models: [{ id: "m", name: "M" }], default: "m", has_key: true }));
  await act(async () => chat.assistantChanged());
  expect(chat.useChatStore.getState().recipient).toBe("openrouter");
  await act(async () => finish(reply({ final: true, text: "старое" })));
  expect(insert).not.toHaveBeenCalled();
  expect(container.querySelector<HTMLTextAreaElement>('form textarea[aria-label="chat.placeholder"]')!.value).toBe("");
  expect(dictation.mock.calls).toEqual([["start"], ["finish"], ["cancel"]]);
});

it("explains a missing TinyASR package and opens its settings without changing the field", async () => {
  dictation.mockResolvedValueOnce(new Response(JSON.stringify({ error: "dictation_tinyasr_pack", args: { language: "ru",
    packages: ["tinyasr-en-ru-uk", "unsafe / path"] } }), { status: 409 }));
  const area = createRef<HTMLTextAreaElement>();
  const onChange = vi.fn();
  const { container } = await mount(<><textarea ref={area} defaultValue="keep this text" />
    <FieldDictation area={area} value="keep this text" onChange={onChange} targetKey="tinyasr-error" /></>);
  const mic = microphones(container)[0];
  await click(mic);
  const alert = container.querySelector('[role="alert"]')!;
  expect(alert.textContent).toContain("dictationTinyAsr.choose");
  expect(alert.textContent).toContain("ru");
  expect(alert.textContent).toContain("tinyasr-en-ru-uk");
  expect(alert.textContent).not.toContain("unsafe");
  expect(container.querySelector<HTMLTextAreaElement>("textarea")!.value).toBe("keep this text");
  expect(onChange).not.toHaveBeenCalled();
  const opened = vi.fn();
  window.addEventListener(OPEN_SETTINGS_EVENT, opened, { once: true });
  await click(Array.from(alert.querySelectorAll<HTMLButtonElement>("button"))[0]);
  expect((opened.mock.calls[0][0] as CustomEvent<string>).detail).toBe("models:tinyasr/ru");
  expect(dictation).toHaveBeenCalledTimes(1);
});

it.each(["setter", "linked setter", "linked editor_open", "linked Back", "reopen", "linked reopen"])("checks delayed assistant dictation on project navigation: %s", async transition => {
  const mode = useStore.getState().mode;
  const closing = transition === "linked Back";
  const pageMode = closing ? "listening" : "speech";
  const storageKey = PROJECT_KEY[pageMode];
  const url = location.href;
  const previous = localStorage.getItem(storageKey);
  if (transition.startsWith("linked")) {
    history.replaceState(null, "", `?mode=${pageMode}&pid=first`);
    if (closing || transition === "linked reopen") localStorage.removeItem(storageKey);
    else localStorage.setItem(storageKey, transition === "linked editor_open" ? "second" : "first");
  }
  useStore.setState({ mode: pageMode });
  onTestFinished(() => {
    history.replaceState(null, "", url);
    useStore.setState({ mode });
    if (previous === null) localStorage.removeItem(storageKey);
    else localStorage.setItem(storageKey, previous);
  });
  let open!: (pid: string | null) => void;
  function Page() {
    const [pid, setProject] = useOpenProject(storageKey);
    open = setProject;
    return pid ? <main key="editor">{pid}</main> : <main key="home">Home</main>;
  }
  expectAgent();
  const { container } = await mount(<><Page /><AssistantPanel onClose={vi.fn()} /></>);
  if (!transition.startsWith("linked")) await act(async () => open("first"));
  expect(container.querySelector("main")!.textContent).toBe("first");
  const area = assistantComposer(container);
  const insert = mockNativeInsertion(area);
  area.focus();
  const mic = microphones(area.form!)[0];
  await click(mic);
  if (transition.endsWith("reopen")) {
    await act(async () => requestOpen(pageMode, "first"));
    expect(mic.getAttribute("aria-label")).toBe("fieldDictation.finish");
  }
  let finish!: (response: Response) => void;
  dictation.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await click(mic);
  if (transition.endsWith("reopen")) {
    await act(async () => requestOpen(pageMode, "first"));
    await act(async () => finish(reply({ final: true, text: "retained" })));
    expect(area.value).toBe("retained");
    expect(insert).toHaveBeenCalledTimes(1);
    expect(dictation.mock.calls).toEqual([["start"], ["finish"]]);
    return;
  }
  await act(async () => {
    if (transition === "linked editor_open") requestOpen("speech", "second");
    else open(closing ? null : "second");
  });
  expect(container.querySelector("main")!.textContent).toBe(closing ? "Home" : "second");
  expect(dictation.mock.calls).toEqual([["start"], ["finish"], ["cancel"]]);
  await act(async () => finish(reply({ final: true, text: "late" })));
  expect(insert).not.toHaveBeenCalled();
  expect(assistantComposer(container)).toBe(area);
  expect(area.value).toBe("");
});

it.each(["speech", "listening"] as const)("dictates without storage and cancels on navigation in %s", async mode => {
  const previousMode = useStore.getState().mode;
  const url = location.href;
  history.replaceState(null, "", mode === "speech" ? "?mode=speech" : "?mode=listening&pid=first");
  useStore.setState({ mode });
  onTestFinished(() => {
    history.replaceState(null, "", url);
    useStore.setState({ mode: previousMode });
  });
  const denied = vi.fn(() => { throw new DOMException("Denied", "SecurityError"); });
  vi.stubGlobal("localStorage", { getItem: denied, setItem: denied, removeItem: denied });
  function Page() {
    const [pid] = useOpenProject(PROJECT_KEY[mode]);
    return <main key={pid}>{pid ?? "Home"}</main>;
  }
  expectAgent();
  const { container } = await mount(<><Page /><AssistantPanel onClose={vi.fn()} /></>);
  expect(denied).toHaveBeenCalled();
  expect(container.querySelector("main")!.textContent).toBe(mode === "speech" ? "Home" : "first");
  const area = assistantComposer(container);
  area.focus();
  await dictate(area.form!, area);
  expect(area.value).toBe("новый текст");
  await click(microphones(area.form!)[0]);
  await act(async () => requestOpen(mode, "second"));
  expect(container.querySelector("main")!.textContent).toBe("second");
  expect(dictation.mock.calls).toEqual([["start"], ["finish"], ["start"], ["cancel"]]);
  expect(area.value).toBe("новый текст");
});

it.each([
  ["key", "openai_key"], ["label", "OpenAI Key"], ["key", "openrouter_key"], ["label", "OpenRouter Key"],
  ["key", "jwt"], ["label", "JSON Web Token"], ["role", "jwt_token"], ["label", "JWT (optional)"],
  ["label", "Ключ OpenRouter"], ["label", "Токен GitHub"], ["label", "Ключ для OpenAI"],
  ["label", "Ключ от Runware"], ["label", "OpenRouter ключ"],
  ["key", "elevenlabs_key"], ["label", "ElevenLabs Key"], ["key", "webhook_key"], ["label", "Webhook key"],
  ["label", "GitHub token"], ["label", "Webhook secret"], ["label", "Vendor secret (optional)"],
  ["label", "GitHub OAuth token"], ["label", "GitHub OAuth2 token"], ["label", "OAuth client secret"],
  ["role", "oauth_token_value"], ["label", "GitHub OAuth 2.0 token (optional)"],
  ["role", "customProviderKey"], ["key", "third_party_key"], ["label", "Vendor key (optional)"],
  ["label", "API-ключ"], ["label", "API-токен"], ["role", "fal_key"], ["key", "runwareKey"],
  ["key", "access_key"], ["key", "signing_key"], ["role", "accessKey"], ["role", "password"],
  ["key", "passphrase"], ["label", "Passphrase"], ["role", "pwd"], ["key", "pwd"],
  ["key", "access_token"], ["label", "Token"], ["role", "apiToken"],
  ["key", "api_keys"], ["label", "API keys"], ["key", "access_tokens"], ["label", "Access tokens"],
  ["role", "apiKeys"], ["role", "accessTokens"], ["label", "Client secrets"], ["key", "provider_secrets"],
  ["key", "keys"], ["label", "Tokens (optional)"], ["label", "Vendor keys"], ["key", "api_keys_list"],
  ["key", "clientToken"], ["label", "Client token (optional)"], ["role", "client_token"],
  ["key", "passwd"], ["key", "secret"], ["role", "client_secret"], ["label", "Secret"],
  ["key", "secret_key_pem"], ["label", "Secret key (PEM)"], ["role", "secretKeyPem"],
  ["key", "secret_value"], ["label", "Secret value"], ["role", "secretValue"],
  ["label", "Clé secrète"], ["label", "Clef secrète"], ["label", "Clave secreta"], ["label", "Chave secreta"],
  ["key", "provider_key"], ["key", "service_key"], ["key", "master_key"], ["key", "public_key"],
  ["key", "ssh_key"], ["key", "key_pem"], ["label", "Secret token (optional)"],
  ["label", "Mot de passe"], ["label", "Contraseña"], ["label", "Senha"], ["label", "Пароль"],
  ["key", "key"], ["label", "Key (required)"], ["label", "Token (optional)"], ["label", "Token:"],
  ["label", "Токен доступа"], ["label", "Токен"], ["label", "令牌"], ["label", "访问令牌（可选）"],
  ["label", "Токен авторизации"], ["label", "Секретный ключ"], ["label", "Приватный ключ"],
  ["label", "Ключ API"], ["label", "Jeton"], ["label", "Token optional"], ["label", "Key required"],
  ["label", "Password(optional)"], ["role", "pass_phrase"], ["key", "provider_secret"], ["label", "API secret"],
  ["label", "密码"], ["label", "Jeton d’accès"], ["label", "Token de acceso"], ["label", "Token de acesso"],
  ["label", "Clef privée"], ["label", "Clé"], ["label", "Clave"], ["label", "Chave"],
  ["role", "private_key"], ["key", "authToken"], ["key", "encryption_key"], ["key", "bearer_token"],
  ["key", "refresh_token"], ["role", "sessionToken"], ["label", "Security key"], ["key", "provider_token"],
  ["label", "Clé d’accès"], ["label", "Clave de acceso"], ["label", "Chave de API"],
  ["label", "Clé de sécurité"], ["label", "Clave de seguridad"], ["label", "Chave de segurança"],
  ["label", "Clé d’API"], ["label", "Clave privada"], ["label", "Chave privada"],
  ["label", "Clef"], ["label", "Jeton d’authentification"], ["label", "Clave de autenticación"],
  ["label", "Chave de autenticação"],
  ["label", "Ключ доступа"], ["label", "访问密钥"], ["label", "Signing key"],
] as const)("excludes credentials identified by %s: %s", async (property, name) => {
  const field = { key: "data", label: "Data", type: "textarea", advanced: false, required: true, [property]: name } as const;
  const { container } = await mount(<FormFields fields={[field]} values={{}} onChange={vi.fn()} />);
  expect(container.querySelector("textarea")).not.toBeNull();
  expect(microphones(container)).toHaveLength(0);
});

it("keeps credential roles and explicit API keys protected even under a musical label", async () => {
  const field = { key: "key", label: "Musical key", type: "textarea", advanced: false, required: true } as const;
  const { container } = await mount(<FormFields fields={[{ ...field, role: "secret" }, { ...field, key: "api_key" }]}
    values={{}} onChange={vi.fn()} />);
  expect(container.querySelectorAll("textarea")).toHaveLength(2);
  expect(microphones(container)).toHaveLength(0);
});

it("dictates MCP instructions without saving and blocks recording on reload and confirmation", async () => {
  const base = { id: "live", base: null, tools: ["studio_read"], instructions: "Read", instruction_bytes: 4, schema_bytes: 10 };
  const snapshot = (revision: string, instructions: string) => reply({
    revision, default: "mine", available: base.tools, profiles: [base, { ...base, id: "mine", base: "live", instructions }],
  });
  reads.set("/mcp/profiles", snapshot("r1", "Before"));
  const { container } = await mount(<McpProfiles />);
  const button = (action: string) => Array.from(container.querySelectorAll("button"))
    .find(item => item.textContent === "mcpProfiles." + action)!;
  expect(microphones(container)).toHaveLength(0);
  await click(button("edit"));
  const area = container.querySelector<HTMLTextAreaElement>('.dictation-field textarea[aria-describedby]')!;
  expect(area.labels![0].htmlFor).toBe(area.id);
  area.focus();
  const start = area.value.indexOf("Before");
  area.setSelectionRange(start, start + 6);
  await dictate(container, area);
  expect(JSON.parse(area.value).instructions).toBe("новый текст");
  let reload!: (response: Response) => void;
  reads.set("/mcp/profiles", new Promise(resolve => { reload = resolve; }));
  await click(button("reload"));
  const mic = microphones(container)[0];
  expect(area.readOnly).toBe(true);
  expect(mic.disabled).toBe(true);
  await click(mic);
  await act(async () => reload(snapshot("r2", "External")));
  expect(mic.disabled).toBe(false);
  await click(button("save"));
  expect(area.closest("[inert]")).not.toBeNull();
  expect(mic.disabled).toBe(true);
  await click(mic);
  expect(dictation.mock.calls).toEqual([["start"], ["finish"]]);
});

it.each([["prompt", "Prompt"], ["key_changes", "Key changes"], ["token_instructions", "Token instructions"],
  ["keywords", "Ключевые слова"], ["secretary", "Secretary notes"],
  ["clef_notes", "Скрипичный ключ"], ["jwt_notes", "Notes on JWT usage"],
  ["musical_key", "Musical key"], ["song_key", "Song key"], ["minorKey", "Minor key"],
  ["musical_keys", "Musical keys"], ["keys", "Musical keys"],
  ["key", "Musical key"],
  ["clef", "Clave de sol"], ["treble_clef", "Clé de sol"], ["bass_clef", "Clef de fa"],
  ["music_key", "Music key"], ["major_key", "Major key"], ["track_key", "Track key"],
  ["melody_key", "Melody key"], ["pitch_key", "Pitch key"], ["tonal_key", "Tonal key"],
  ["lyrics", "Lyrics in a minor key"], ["story", "Tell me a secret"], ["notes", "Secret garden"],
  ["directions", "Change the musical key"], ["instructions", "Describe a token"]])(
  "dictates into ordinary %s text, respecting limits and excluding keys", async (key, label) => {
  const change = vi.fn();
  const field = { key, label, type: "textarea", advanced: false, required: true, max_length: 25 } as const;
  const fields = [field, { ...field, key: "api_key" }];
  function Form() {
    const [values, setValues] = useState<Record<string, unknown>>({ [key]: "A\n\u{1f600}old!", api_key: "unchanged", other: 2 });
    return <FormFields fields={fields} values={values} onChange={next => {
      change(next);
      setValues(next);
    }} />;
  }
  const { container } = await mount(<Form />);
  expect(microphones(container)).toHaveLength(1);
  const areas = Array.from(container.querySelectorAll<HTMLTextAreaElement>("textarea"));
  expect(areas).toHaveLength(2);
  const area = areas.find(input => input.value === "A\n\u{1f600}old!")!;
  expect(area.labels![0].textContent).toBe(label + " *");
  expect(area.labels![0].htmlFor).toBe(area.id);
  expect(area.closest(".dictation-field")?.querySelector("button")).toBe(microphones(container)[0]);
  const protectedArea = areas.find(input => input.value === "unchanged")!;
  expect(protectedArea.labels![0].htmlFor).toBe(protectedArea.id);
  expect(protectedArea.closest(".dictation-field")).toBeNull();
  expect(area.maxLength).toBe(25);
  area.focus();
  area.setSelectionRange(4, 7);
  await dictate(container, area);
  expect(change.mock.calls).toEqual([[{ [key]: "A\n\u{1f600}новый текст!", api_key: "unchanged", other: 2 }]]);
  expect(protectedArea.value).toBe("unchanged");
  expect(area.value).toBe("A\n\u{1f600}новый текст!");
});

it("dictates a report as a normal edit without overriding a GitHub opt-out or submitting", async () => {
  const { container } = await mount(<ProblemReportDialog open onClose={vi.fn()} />);
  const prefill = Array.from(container.querySelectorAll<HTMLInputElement>('input[type="checkbox"]'))
    .find(input => input.closest("label")?.textContent === "report.githubPrefill")!;
  expect(prefill.checked).toBe(true);
  await act(async () => prefill.click());
  expect(prefill.checked).toBe(false);
  const area = container.querySelector<HTMLTextAreaElement>('textarea[placeholder="report.whatPlaceholder"]')!;
  area.focus();
  area.setSelectionRange(0, 0);
  expect(microphones(container)).toHaveLength(3);
  for (const field of container.querySelectorAll("textarea")) {
    const label = field.labels![0];
    const mic = microphones(label.parentElement!)[0];
    expect(label.contains(mic)).toBe(false);
    expect(mic.closest(".dictation-field")).toBe(field.parentElement);
    expect([...mic.classList]).toEqual(expect.arrayContaining([
      "text-[var(--color-muted)]", "opacity-80", "enabled:hover:opacity-100", "focus-visible:opacity-100", "self-start", "justify-self-end", "size-8", "row-start-1", "col-start-1",
    ]));
  }
  await dictate(area.labels![0].parentElement!, area);
  expect(area.value).toBe("новый текст");
  expect(prefill.checked).toBe(false);
  expect(container.querySelector<HTMLButtonElement>('button[type="submit"]')!.disabled).toBe(false);
  expect(dictation.mock.calls).toEqual([["start"], ["finish"]]);
});
