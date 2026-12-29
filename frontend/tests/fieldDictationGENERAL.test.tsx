import { act, useState } from "react";
import { afterEach, beforeEach, expect, it, onTestFinished, vi } from "vitest";
import AssistantPanel from "../src/components/AssistantPanel";
import McpProfiles from "../src/components/McpProfiles";
import { PROJECT_KEY, requestOpen, useOpenProject } from "../src/lib/openProject";
import { useStore } from "../src/store";
import FormFields from "../src/components/cloud/FormFields";
import ProblemReportDialog from "../src/components/settings/ProblemReportDialog";
import * as chat from "../src/lib/chat";
import * as person from "../src/lib/person";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key, language: "ru" } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "ru" } }) }));

const reply = (body: unknown) => new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });
const network = vi.fn(async (url: string, init: RequestInit) => {
  if (!url.endsWith("/record/dictation")) throw new Error(url);
  switch (JSON.parse(String(init.body)).op) {
    case "start": return reply({ session: "local" });
    case "finish": return reply({ final: true, text: "новый текст" });
    case "cancel": return reply({ ok: true });
    default: throw new Error(String(init.body));
  }
});

beforeEach(() => {
  vi.useFakeTimers();
  network.mockReset();
  vi.stubGlobal("fetch", network);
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

async function dictate(container: HTMLElement, area: HTMLTextAreaElement) {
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
  const mic = microphones(container)[0];
  await click(mic);
  expect(mic.getAttribute("aria-label"), container.textContent!).toBe("fieldDictation.finish");
  await click(mic);
  expect(network.mock.calls.map(([, init]) => JSON.parse(String(init.body)).op)).toEqual(["start", "finish"]);
  expect(insert, container.textContent!).toHaveBeenCalledTimes(1);
}

it("discards a delayed finish when the assistant switches recipient with an empty draft", async () => {
  const models = vi.fn()
    .mockResolvedValueOnce(reply({ assistant: "agent", agent_connected: true, agent_polling: true, models: [], has_key: false, default: null }))
    .mockResolvedValueOnce(reply({ assistant: "openrouter", models: [{ id: "m", name: "M" }], default: "m", has_key: true }));
  vi.stubGlobal("fetch", (url: string, init: RequestInit) =>
    url.endsWith("/chat/models") ? models() : network(url, init));
  const { container } = await mount(<AssistantPanel onClose={vi.fn()} />);
  expect(chat.useChatStore.getState().recipient).toBe("agent");
  container.querySelector("textarea")!.focus();
  const mic = microphones(container)[0];
  await click(mic);
  expect(mic.getAttribute("aria-label")).toBe("fieldDictation.finish");
  let finish!: (response: Response) => void;
  network.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await click(mic);
  await act(async () => chat.assistantChanged());
  expect(chat.useChatStore.getState().recipient).toBe("openrouter");
  await act(async () => finish(reply({ final: true, text: "старое" })));
  expect(container.querySelector("textarea")!.value).toBe("");
  expect(network.mock.calls.map(([, init]) => JSON.parse(String(init.body)).op)).toEqual(["start", "finish", "cancel"]);
});

it.each(["setter", "linked setter", "linked editor_open", "linked Back"])("cancels delayed assistant dictation on project switch: %s", async transition => {
  const mode = useStore.getState().mode;
  const closing = transition === "linked Back";
  const pageMode = closing ? "listening" : "speech";
  const storageKey = PROJECT_KEY[pageMode];
  const url = location.href;
  const previous = localStorage.getItem(storageKey);
  if (transition !== "setter") {
    history.replaceState(null, "", `?mode=${pageMode}&pid=first`);
    if (closing) localStorage.removeItem(storageKey);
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
  network.mockResolvedValueOnce(reply({ assistant: "agent", agent_connected: true, agent_polling: true,
    models: [], has_key: false, default: null }));
  const { container } = await mount(<><Page /><AssistantPanel onClose={vi.fn()} /></>);
  if (transition === "setter") await act(async () => open("first"));
  expect(container.querySelector("main")!.textContent).toBe("first");
  const area = container.querySelector("textarea")!;
  area.focus();
  const mic = microphones(container)[0];
  await click(mic);
  let finish!: (response: Response) => void;
  network.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await click(mic);
  await act(async () => {
    if (transition === "linked editor_open") requestOpen("speech", "second");
    else open(closing ? null : "second");
  });
  expect(container.querySelector("main")!.textContent).toBe(closing ? "Home" : "second");
  expect(JSON.parse(String(network.mock.calls.at(-1)![1].body)).op).toBe("cancel");
  await act(async () => finish(reply({ final: true, text: "late" })));
  expect(area.value).toBe("");
});

it.each([
  ["key", "access_key"], ["key", "signing_key"], ["role", "accessKey"], ["role", "password"],
  ["key", "passphrase"], ["label", "Passphrase"], ["role", "pwd"], ["key", "pwd"],
  ["key", "access_token"], ["label", "Token"], ["role", "apiToken"],
  ["key", "clientToken"], ["label", "Client token (optional)"], ["role", "client_token"],
  ["key", "passwd"], ["key", "secret"], ["role", "client_secret"], ["label", "Secret"],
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
  ["label", "Ключ доступа"], ["label", "访问密钥"], ["label", "Signing key"],
] as const)("excludes credentials identified by %s: %s", async (property, name) => {
  const field = { key: "data", label: "Data", type: "textarea", advanced: false, required: true, [property]: name } as const;
  const { container } = await mount(<FormFields fields={[field]} values={{}} onChange={vi.fn()} />);
  expect(container.querySelector("textarea")).not.toBeNull();
  expect(microphones(container)).toHaveLength(0);
});

it("dictates MCP instructions without saving and blocks recording on reload and confirmation", async () => {
  const base = { id: "live", base: null, tools: ["studio_read"], instructions: "Read", instruction_bytes: 4, schema_bytes: 10 };
  const snapshot = (revision: string, instructions: string) => reply({
    revision, default: "mine", available: base.tools, profiles: [base, { ...base, id: "mine", base: "live", instructions }],
  });
  network.mockResolvedValueOnce(snapshot("r1", "Before"));
  const { container } = await mount(<McpProfiles />);
  const button = (action: string) => Array.from(container.querySelectorAll("button"))
    .find(item => item.textContent === "mcpProfiles." + action)!;
  expect(microphones(container)).toHaveLength(0);
  await click(button("edit"));
  const area = container.querySelector("textarea")!;
  area.focus();
  const start = area.value.indexOf("Before");
  area.setSelectionRange(start, start + 6);
  network.mockClear();
  await dictate(container, area);
  expect(JSON.parse(area.value).instructions).toBe("новый текст");
  let reload!: (response: Response) => void;
  network.mockReturnValueOnce(new Promise(resolve => { reload = resolve; }));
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
  expect(network).toHaveBeenCalledTimes(3);
});

it.each([["prompt", "Prompt"], ["key_changes", "Key changes"], ["token_instructions", "Token instructions"],
  ["keywords", "Ключевые слова"], ["secretary", "Secretary notes"],
  ["lyrics", "Lyrics in a minor key"], ["story", "Tell me a secret"], ["notes", "Secret garden"],
  ["directions", "Change the musical key"], ["instructions", "Describe a token"]])(
  "dictates into ordinary %s text, respecting limits and excluding keys", async (key, label) => {
  const change = vi.fn();
  const field = { key, label, type: "textarea", advanced: false, required: true, max_length: 25 } as const;
  const fields = [field, { ...field, key: "api_key" }];
  function Form() {
    const [values, setValues] = useState<Record<string, unknown>>({ [key]: "A\n\u{1f600}old!", other: 2 });
    return <FormFields fields={fields} values={values} onChange={next => {
      change(next);
      setValues(next);
    }} />;
  }
  const { container } = await mount(<Form />);
  expect(microphones(container)).toHaveLength(1);
  const area = container.querySelector("textarea")!;
  expect(area.maxLength).toBe(25);
  area.focus();
  area.setSelectionRange(4, 7);
  await dictate(container, area);
  expect(change.mock.calls).toEqual([[{ [key]: "A\n\u{1f600}новый текст!", other: 2 }]]);
  expect(area.value).toBe("A\n\u{1f600}новый текст!");
});

it("dictates a report as a normal edit without prefilling GitHub or submitting", async () => {
  const { container } = await mount(<ProblemReportDialog open onClose={vi.fn()} />);
  const prefill = container.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')[1];
  await act(async () => prefill.click());
  expect(prefill.checked).toBe(true);
  const area = container.querySelector("textarea")!;
  area.focus();
  area.setSelectionRange(0, 0);
  expect(microphones(container)).toHaveLength(3);
  await dictate(container, area);
  expect(container.querySelector("textarea")!.value).toBe("новый текст");
  expect(prefill.checked).toBe(false);
  expect(container.querySelector<HTMLButtonElement>('button[type="submit"]')!.disabled).toBe(false);
  expect(network).toHaveBeenCalledTimes(2);
});
