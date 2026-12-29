import "./support/initialLanguage";
import { act, createElement } from "react";
import { beforeEach, afterEach, expect, it, vi } from "vitest";
import { connectActing } from "../src/acting-editor";
import { useStore } from "../src/store";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import { resetProjectRevisions } from "../src/lib/api";
import { speechApi } from "../src/lib/speech";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { mount } from "./support/mounted";
import { project, block, take } from "./support/factories";

vi.mock("../src/lib/simpleMode", () => ({ useSimpleMode: () => false }));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(), useEngines: () => null,
}));
vi.mock("../src/lib/voices", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));


(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const native = {
  read: vi.fn(), save: vi.fn(), open: vi.fn(), close: vi.fn(), unlink: vi.fn(),
};
connectActing(native);
const link = { block_id: "a", take: 1, managed: true, plan_id: "plan", recipe_hash: "private-hash" };
const discovery = { pid: "p", rev: 4, ttl_seconds: 600, m1: true, m2: false, capture: false,
  roles: [], blocks: [{ id: "a", role_id: null }, { id: "b", role_id: null }] };
const ui = (pid = "p") => createElement(ProjectEditor, { pid, onBack: vi.fn() });
const click = (button: HTMLButtonElement) => act(async () => { button.click(); });
const requests = vi.fn<typeof fetch>();
let revision: number;

beforeEach(() => {
  vi.resetAllMocks();
  resetProjectRevisions();
  useStore.setState({ stage: "ready", mode: "speech" });
  vi.stubGlobal("__APP_VERSION__", "0.3.5");
  revision = 4;
  native.open.mockImplementation(async pid => ({ ...discovery, pid, rev: revision }));
  native.close.mockResolvedValue(undefined);
  vi.stubGlobal("fetch", requests.mockImplementation(async url => {
    const path = new URL(String(url), "http://localhost").pathname;
    if (path.endsWith("/jobs")) return Response.json({ jobs: [] });
    if (!/^\/projects\/(p|other)$/.test(path)) throw new Error(path);
    const server = project([block("a", "one", [take(1)]), block("b", "two")], {
      _managed_takes: [revision === 4 ? link : { ...link, managed: false, reason: "unlinked" }],
    });
    return Response.json(server, { headers: { "x-project-rev": String(revision) } });
  }));
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

async function panel() {
  const view = await mount(ui());
  const button = (selector: string) => view.container.querySelector<HTMLButtonElement>(selector)!;
  await click(button("#block-a button[aria-expanded]"));
  return { ...view, opener: () => button("button[data-author-unlink]"),
    confirm: () => button("[role=alertdialog] .confirm-danger") };
}

it("unlinks once through the installed editor and reloads the recording", async () => {
  native.unlink.mockImplementation(async () => {
    revision++;
    return { unlinked: true, block_id: "a", take: 1 };
  });
  const view = await panel();
  expect(native.open).toHaveBeenCalledWith("p", expect.any(String), 4);
  await click(view.opener());
  const confirm = view.confirm();
  await act(async () => { confirm.click(); confirm.click(); });
  expect(native.unlink).toHaveBeenCalledTimes(1);
  expect(native.unlink).toHaveBeenCalledWith("p", native.open.mock.calls[0][1], "a", {
    request_id: expect.any(String), expected_revision: 4, take: 1, plan_id: "plan",
    recipe_hash: link.recipe_hash, confirmed: true,
  });
  expect(view.opener()).toBeNull();
  expect(view.container.innerHTML).not.toContain(link.recipe_hash);
  expect(requests.mock.calls.every(([, init]) => !init?.method || init.method === "GET")).toBe(true);
});

it.each(["acting_forbidden", "acting_unavailable"])("keeps playback only on %s", async code => {
  native.open.mockRejectedValue(code);
  const view = await panel();
  expect(native.open).toHaveBeenCalledTimes(1);
  expect(view.opener().disabled).toBe(true);
  expect(native.unlink).not.toHaveBeenCalled();
});

it.each([{ pid: "other" }, { rev: 3 }, { blocks: [] }, { m1: false }])("rejects mismatched discovery %o", async patch => {
  native.open.mockResolvedValue({ ...discovery, ...patch });
  expect((await panel()).opener().disabled).toBe(true);
});

it.each(["expiry", "departure", "parallel read", "escape", "reopen"])("invalidates confirmation on %s", async change => {
  vi.useFakeTimers({ toFake: ["Date", "setTimeout", "clearTimeout"] });
  const view = await panel();
  await click(view.opener());
  const old = view.confirm();
  expect(old.disabled).toBe(false);
  if (change === "expiry") await act(async () => { vi.advanceTimersByTime(600_000); });
  if (change === "departure") await act(async () => { useStore.setState({ stage: "boot" }); });
  if (change === "parallel read") {
    revision++;
    await speechApi.get("p");
  }
  if (change === "escape") await act(async () => {
    old.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  if (change === "reopen") {
    await view.rerender(ui("other"));
    await view.rerender(ui());
    expect(native.close).toHaveBeenCalledWith("p", native.open.mock.calls[0][1]);
    expect(native.open.mock.calls.at(-1)![1]).not.toBe(native.open.mock.calls[0][1]);
  }
  await click(old);
  expect(native.unlink).not.toHaveBeenCalled();
});

it("refreshes a revision without closing the editor", async () => {
  const view = await panel();
  revision++;
  await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "p", rev: revision, by: "agent" } }));
  });
  expect(native.open).toHaveBeenLastCalledWith("p", native.open.mock.calls[0][1], revision);
  expect(native.close).not.toHaveBeenCalled();
  expect(view.opener()).toBeNull();
});

it.each(["acting_forbidden", "acting_unavailable", "project_changed", "managed_take_changed", "lost", "wrong pair"])(
  "does not retry or release protection after %s", async code => {
    if (code === "wrong pair") native.unlink.mockResolvedValue({ unlinked: true, block_id: "b", take: 1 });
    else native.unlink.mockRejectedValue(code);
    const view = await panel();
    await click(view.opener());
    await click(view.confirm());
    expect(native.unlink).toHaveBeenCalledTimes(1);
    expect(view.opener()).not.toBeNull();
    expect(requests.mock.calls.every(([, init]) => init?.method !== "PUT")).toBe(true);
  },
);
