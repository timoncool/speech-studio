// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import RolePicker from "../src/components/talk/RolePicker";
import { readPage, ROLE_CHANGED } from "../src/lib/mcpBridge";
import additions from "../src/locales/additions/roleReview.json";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: {}, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "ru" } }) }));
vi.mock("../src/components/Hint", () => ({ default: () => null }));

const review = {
  role: "one", quotes: ["private phrase", "second", "third"], fixes: ["slow", "pause", "stress"],
  goal: "private goal", comparison: { wpm: { before: 0, now: 123.5 } },
};

function response(id: string, detail: unknown) {
  return Response.json({
    roles: ["one", "two"].map(id => ({ id, name: id, last_review: { goal: "other summary" } })),
    playing: { id, name: id, checks: [], notes: [], turns: 3, turns_taken: 4 },
    review: detail,
  });
}

const fetchRole = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
beforeEach(() => {
  fetchRole.mockReset().mockImplementation(async () => response("one", review));
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", fetchRole);
});
afterEach(() => { vi.unstubAllGlobals(); });

async function openRole() {
  const { container } = await mount(<RolePicker />);
  await act(async () => container.querySelector("button")!.click());
  return container;
}

it("keeps the current review expandable, localized and out of MCP", async () => {
  const container = await openRole();
  expect(fetchRole.mock.calls[0][0]).toContain("/speech/roles?lang=ru&review=current");
  const details = container.querySelector("details")!;
  expect(details.open).toBe(false);
  details.open = true;
  expect(details.hasAttribute("data-mcp-secret")).toBe(true);
  expect(details.hasAttribute("data-person-only")).toBe(true);
  expect(Array.from(details.querySelectorAll("li"), li => li.textContent)).toEqual([...review.quotes, ...review.fixes]);
  expect(details.textContent).toContain(review.goal);
  expect(Array.from(details.querySelectorAll("td"), td => td.textContent)).toEqual(["0", "123,5"]);
  expect(container.textContent).not.toContain("other summary");
  expect(readPage()).not.toContain("private");
});

it("discards a delayed response, rejects mismatched reviews and handles incomplete records", async () => {
  const container = await openRole();
  const changed = () => act(async () => { window.dispatchEvent(new Event(ROLE_CHANGED)); });
  let finish!: (value: Response) => void;
  fetchRole.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await changed();
  expect(container.textContent).not.toContain("private");
  fetchRole.mockResolvedValueOnce(response("two", review));
  await changed();
  await act(async () => finish(response("one", review)));
  expect(container.querySelector("select")!.value).toBe("two");
  expect(container.querySelector("details")).toBeNull();
  fetchRole.mockResolvedValueOnce(response("two", { role: "two", quotes: [], fixes: [], goal: "only goal", comparison: {} }));
  await changed();
  expect(container.textContent).toContain("only goal");
  expect(container.querySelector("table")).toBeNull();
  fetchRole.mockResolvedValueOnce(response("two", { role: "two", problem: true }));
  await changed();
  expect(container.querySelector("[role=alert]")?.textContent).toBe("roleReview.problem");
});

it("changes the role without writing a review", async () => {
  const container = await openRole();
  const select = container.querySelector("select")!;
  fetchRole.mockResolvedValueOnce(Response.json({ playing: { id: "two" } })).mockResolvedValueOnce(response("two", null));
  await act(async () => {
    select.value = "two";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(JSON.parse(String(fetchRole.mock.calls[1][1].body))).toEqual({ id: "two", lang: "ru" });
  expect(container.querySelector("select")!.value).toBe("two");
  expect(container.textContent).not.toContain("private");
  expect(fetchRole).toHaveBeenCalledTimes(3);
});

it.each(["en", "ru", "zh", "es", "pt", "fr", "tr"] as const)("has all review labels in %s", language => {
  const labels = additions[language].roleReview;
  expect(Object.keys(labels)).toEqual(Object.keys(additions.en.roleReview));
  expect(Object.values(labels).every(value => value.trim())).toBe(true);
  if (language !== "en") expect(labels).not.toEqual(additions.en.roleReview);
});
