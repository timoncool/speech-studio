// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount, unmountAll } from "./support/mounted";
import { bundles } from "../src/locales/additions";
import ProblemReportButton from "../src/components/settings/ProblemReportButton";

const { apiFetch, appVersion } = vi.hoisted(() => ({ apiFetch: vi.fn(), appVersion: vi.fn() }));
vi.mock("../src/lib/api", () => ({ BASE: "", apiFetch, api: {} }));
vi.mock("../src/lib/appVersion", () => ({ appVersion }));
vi.mock("../src/components/FieldDictation", () => ({
  default: ({ inset }: { inset: boolean }) => <button type="button" data-inset={inset} />,
}));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    i18n: { language: "ru" },
    t: (key: string, options?: { min: number }) => {
      const text = key.split(".").reduce<unknown>((node, part) => (node as Record<string, unknown>)[part], bundles.ru);
      return options ? String(text).replace("{{min}}", String(options.min)) : text;
    },
  }),
}));

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("Unexpected external request")));
  apiFetch.mockReset();
  appVersion.mockReturnValue("0.7.0");
});

afterEach(async () => {
  await unmountAll();
  vi.unstubAllGlobals();
});

async function openDialog() {
  const { container } = await mount(<ProblemReportButton gpu={null} className="" label="Report" />);
  const launch = container.querySelector("button")!;
  launch.focus();
  await act(async () => launch.click());
  return launch;
}

function button(label: string) {
  return Array.from(document.querySelectorAll("button")).find(item => item.textContent === label)!;
}

function enter(value: string) {
  const field = document.querySelector("textarea")!;
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, value);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

it("labels each type and links the validation action to the required field without sending", async () => {
  appVersion.mockReturnValue("0.0.0-test");
  await openDialog();
  expect(document.body.textContent).not.toContain("0.0.0-test");
  for (const [name, count] of [["Ошибка", 3], ["Идея", 3], ["Вопрос", 1]] as const) {
    act(() => button(name).click());
    expect(button(name).getAttribute("aria-checked")).toBe("true");
    expect(document.querySelectorAll("textarea")).toHaveLength(count);
    const field = document.querySelector("textarea")!;
    expect(field.required).toBe(true);
    expect(document.querySelector(`label[for="${field.id}"]`)?.textContent).toContain("(обязательно)");
    expect(field.parentElement?.querySelectorAll("button")).toHaveLength(1);
    expect(field.parentElement?.querySelector('[data-inset="true"]')).toBeTruthy();
    enter("   коротко ");
    act(() => button("Предпросмотр").click());
    expect(document.activeElement).toBe(field);
    expect(document.getElementById(field.getAttribute("aria-describedby")!)?.textContent).toContain("10");
    enter("Playback stops");
    expect(field.hasAttribute("aria-invalid")).toBe(false);
  }
  expect(apiFetch).not.toHaveBeenCalled();
});

it("separates the external form from preview, restores edits and retries without replaying confirmation", async () => {
  const launch = await openDialog();
  const form = document.querySelector("form")!;
  expect(form.textContent).toContain("v0.7.0");
  expect(form.textContent).toContain("Его увидят все");
  expect(Array.from(form.querySelectorAll("input"), input => input.checked)).toEqual([true, true]);
  act(() => button("Вопрос").click());
  enter("How can I play audio");
  const link = form.querySelector("a")!;
  expect(document.getElementById(link.getAttribute("aria-describedby")!)?.textContent).toContain("без журнала");
  expect(new URL(link.href).searchParams.get("template")).toBe("3-question.yml");
  expect(new URL(link.href).searchParams.has("log")).toBe(false);
  link.addEventListener("click", event => event.preventDefault());
  act(() => link.click());
  expect(apiFetch).not.toHaveBeenCalled();
  const preview = (token: string) => Response.json({
    token,
    public: { kind: "question", what: "How can I play audio", version: "0.7.0", os: "Windows", gpu: {} },
    technical: { schema: 1, app: "speech", ui_lang: "ru", gpu: {}, install: true, machine: false },
  });
  apiFetch.mockResolvedValueOnce(preview("first")).mockResolvedValueOnce(preview("second"))
    .mockRejectedValueOnce(new Error("offline")).mockResolvedValueOnce(preview("third"));
  await act(async () => button("Предпросмотр").click());
  expect(form.querySelector("a")).toBeNull();
  act(() => button("Вернуться к редактированию").click());
  expect(form.querySelector("textarea")?.value).toBe("How can I play audio");
  await act(async () => button("Отмена").click());
  expect(document.activeElement).toBe(launch);
  await act(async () => launch.click());
  expect(document.querySelector("textarea")?.value).toBe("How can I play audio");
  await act(async () => button("Предпросмотр").click());
  await act(async () => button("Опубликовать на GitHub").click());
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("проверьте соединение");
  expect(document.querySelector("textarea")?.value).toBe("How can I play audio");
  await act(async () => button("Повторить предпросмотр").click());
  const draft = { action: "preview", kind: "question", what: "How can I play audio", includeLog: true };
  expect(apiFetch.mock.calls.map(([, init]) => JSON.parse(init.body))).toEqual([
    draft, draft, { action: "confirm", token: "second" }, draft,
  ]);
});
