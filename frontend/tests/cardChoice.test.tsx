import "./support/initialLanguage";
import { act } from "react";
import { expect, it, onTestFinished, vi } from "vitest";
import DeviceTargets from "../src/components/setup/DeviceTargets";
import { BASE } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import type { ModelRoute, Package, Target } from "../src/lib/modelRoutes";
import { mount } from "./support/mounted";

const first = "t1-" + "a".repeat(64);
const second = "t1-" + "b".repeat(64);
const auto = "t1-" + "c".repeat(64);
let serial = 0;

function fixture() {
  const route_id = "cards-" + ++serial;
  const pkg: Package = { route_id, unitId: "voice", variant: "q8", generation: "gen", release_id: "one",
    installed: true, selected: true, busy: false, revision: "rev", targetId: first, downloadBytes: 0,
    files: [{ fileId: "weights", bytes: 12, missing: false }], package: null,
    session: { seed: 2 }, request: { frames: 8 } };
  const card: Target = { targetId: first, backend: "cuda", build: "cuda12", kind: "cuda", capability: "fixed",
    state: "ready", reason: null, displayName: "Test RTX", slot: 0, requiredBytes: 16, availableBytes: 64 };
  const alternative = { ...card, targetId: second, slot: 1 };
  const route: ModelRoute = { route_id, model: "voice", engine: "audio.cpp", mode: "offline", task: "tts",
    requested_backend: "auto", planned_backend: "cuda", backend: "cuda", running: true, selectable: true,
    requested_device: null, actual_device: null, release_id: "one", generation: "gen", identity_reason: null,
    selection_reason: null, reason: null, revision: "rev", packages: [pkg], profile_params: { request: {}, session: {} },
    requestedTargetId: first, plannedTargetId: first, runningTargetId: first, previousTargetId: second,
    targets: [card, alternative, { ...card, targetId: auto, kind: "auto", slot: null }] };
  const posts: Record<string, string>[] = [];
  const override: Record<string, unknown> = {};
  const fetch = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
    if (init?.method !== "POST") return Response.json({});
    expect(url).toBe(BASE + "/engine/select");
    const body = JSON.parse(String(init.body));
    posts.push(body);
    return Response.json({ ...pkg, ...body, requestedTargetId: body.targetId, planId: "token",
      plannedTargetId: body.targetId === auto ? second : body.targetId, ...override });
  });
  onTestFinished(() => fetch.mockRestore());
  async function open() {
    const view = await mount(<DeviceTargets route={route} pkg={pkg} disabled={false} />);
    const [rollback, action] = view.container.querySelectorAll("button");
    const [current, next, automatic] = view.container.querySelectorAll("input");
    return { ...view, current, next, automatic, rollback, action };
  }
  return { open, route, pkg, alternative, posts, override };
}

async function click(button: HTMLElement) {
  await act(async () => { button.click(); });
}

it("previews the second identical GPU, confirms once and previews rollback without changing running status", async () => {
  const { open, route, pkg, posts } = fixture();
  const view = await open();
  expect(view.current.labels![0].textContent).toContain("Test RTX");
  expect(view.next.labels![0].textContent).toContain("Test RTX");
  expect(view.current.labels![0].textContent).not.toBe(view.next.labels![0].textContent);
  expect(view.container.textContent).not.toContain("aaaaaaaa");
  await click(view.next);
  expect(posts).toHaveLength(0);
  await click(view.action);
  const selection = { route_id: route.route_id, release_id: "one", targetId: second, session: pkg.session, request: pkg.request };
  expect(posts).toEqual([{ ...selection, mode: "plan" }]);
  expect(view.container.querySelector('[role="status"]')!.textContent).toContain(i18n.t("up08.running") + ": " + i18n.t("targetChoice.slot", { n: "0" }));
  await view.unmount();
  const reopened = await open();
  expect(reopened.next.checked).toBe(true);
  expect(reopened.action.textContent).toBe(i18n.t("up08.confirm"));
  await act(async () => { reopened.action.click(); reopened.action.click(); });
  expect(posts[1]).toEqual({ ...selection, revision: "rev", planId: "token" });
  expect(posts).toHaveLength(2);
  await reopened.unmount();
  route.plannedTargetId = route.requestedTargetId = pkg.targetId = second;
  route.previousTargetId = first;
  route.revision = pkg.revision = "new";
  const updated = await open();
  await click(updated.rollback);
  expect(posts[2]).toEqual({ ...selection, targetId: first, mode: "plan" });
  expect(updated.action.textContent).toBe(i18n.t("up08.confirm"));
  expect(document.activeElement).toBe(updated.action);
  await click(updated.action);
  expect(posts[3]).toEqual({ ...selection, targetId: first, revision: "new", planId: "token" });
});

it.each([{ plannedTargetId: first }, { requestedTargetId: auto }, { revision: "changed" },
  { planId: "" }, { session: {} }, { downloadBytes: 1 }])("rejects a mismatched preview %o", async bad => {
  const { open, override, posts } = fixture();
  Object.assign(override, bad);
  const view = await open();
  await click(view.next);
  await click(view.action);
  expect(view.container.querySelector('[role="alert"]')!.textContent).toContain(i18n.t("up08.changed"));
  expect(view.action.textContent).toBe(i18n.t("deviceTargets.plan"));
  expect(posts).toHaveLength(1);
});

it("accepts an Auto preview on another GPU but rejects substitution on confirmation", async () => {
  const { open, override } = fixture();
  const view = await open();
  await click(view.automatic);
  await click(view.action);
  expect(view.action.textContent).toBe(i18n.t("up08.confirm"));
  override.plannedTargetId = first;
  await click(view.action);
  expect(view.container.querySelector('[role="alert"]')!.textContent).toContain(i18n.t("up08.changed"));
});

it.each([{ build: "cuda13" }, { backend: "vulkan" }, { availableBytes: 1 }, { reason: "device_missing" },
  { targetId: first }, { targetId: "bad" }])("blocks incompatible rollback and masks identifiers %o", async bad => {
  const { open, alternative, posts } = fixture();
  Object.assign(alternative, bad, { displayName: "GPU-12345678-1234", capability: "C:/private" });
  const view = await open();
  expect(view.next.disabled).toBe(true);
  expect(view.rollback.disabled).toBe(true);
  expect(view.container.textContent).not.toMatch(/GPU-|private|device_missing|t1-/);
  await click(view.rollback);
  expect(posts).toHaveLength(0);
});
