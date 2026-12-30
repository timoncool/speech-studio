import "./support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import DeviceTargets from "../src/components/setup/DeviceTargets";
import ModelRouteSettings from "../src/components/setup/ModelRouteSettings";
import { BASE, SELECTION_CHANGED, type SetupStatus } from "../src/lib/api";
import { openDeviceTargets } from "../src/lib/deviceTargets";
import i18n from "../src/lib/i18n";
import type { ModelRoute, Package } from "../src/lib/modelRoutes";
import { mount } from "./support/mounted";

function fixture(id: string) {
  const cpu = "t1-" + "a".repeat(64);
  const automatic = "t1-" + "b".repeat(64);
  const route = { route_id: id, model: "audio8", task: "tts", mode: "streaming",
    planned_backend: "cpu", revision: "rev", requestedTargetId: cpu, plannedTargetId: cpu,
    targets: [{ targetId: cpu, kind: "cpu", backend: "cpu", state: "ready" },
      { targetId: automatic, kind: "auto", backend: "cpu", state: "ready" }] } as ModelRoute;
  const pkg: Package = { route_id: route.route_id, release_id: "one", unitId: "audio8", variant: "q8",
    revision: "rev", targetId: cpu, generation: "generation", installed: true, selected: true, busy: false, downloadBytes: 0, files: [], package: null };
  return { cpu, automatic, route, pkg };
}

it("plans and confirms one selection while sharing the pending request across windows", async () => {
  const { cpu, automatic, route, pkg } = fixture("flow-route");
  const posts: unknown[] = [];
  const downloads: string[] = [];
  const fetcher = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
    if (String(url).includes("/setup/download")) downloads.push(String(url));
    if (url !== BASE + "/engine/select") return Response.json({});
    const body = JSON.parse(String(init?.body));
    posts.push(body);
    return Response.json({ ...pkg, ...body, revision: "rev", planId: "plan",
      requestedTargetId: automatic, plannedTargetId: cpu, selected: !body.mode });
  });
  const reread = vi.fn();
  window.addEventListener(SELECTION_CHANGED, reread);
  try {
    const view = await mount(<><DeviceTargets route={route} pkg={pkg} disabled={false} />
      <DeviceTargets route={route} pkg={pkg} disabled={false} /></>);
    const [first, second] = view.container.querySelectorAll("fieldset");
    await act(async () => { first.querySelectorAll("input")[1].click(); });
    await act(async () => { first.querySelector("button")!.click(); });
    expect(posts).toEqual([{ route_id: route.route_id, release_id: "one", targetId: automatic,
      session: {}, request: {}, mode: "plan" }]);
    expect(route.requestedTargetId).toBe(cpu);
    await view.rerender(<><DeviceTargets route={{ ...route }} pkg={pkg} disabled={false} />
      <DeviceTargets route={{ ...route }} pkg={pkg} disabled={false} /></>);
    await act(async () => { first.querySelector("button")!.click(); second.querySelector("button")!.click(); });
    expect(posts).toEqual([{ route_id: route.route_id, release_id: "one", targetId: automatic,
      session: {}, request: {}, mode: "plan" }, { route_id: route.route_id, release_id: "one", targetId: automatic,
      session: {}, request: {}, revision: "rev", planId: "plan" }]);
    expect(reread).toHaveBeenCalled();
    expect(downloads).toEqual([]);
    await view.unmount();
  } finally {
    window.removeEventListener(SELECTION_CHANGED, reread);
    fetcher.mockRestore();
  }
});

it("focuses the latest requested route when the settings window opens late", async () => {
  const first = fixture("focus-first").route;
  const second = fixture("focus-second").route;
  const status = { engine_capabilities: { schema: 1, routes: [first, second].map(route => ({
    ...route, engine: "audio.cpp", packages: [], planned_backend: "cpu",
  })) } } as unknown as SetupStatus;
  await act(async () => {
    openDeviceTargets(first.route_id);
    openDeviceTargets(second.route_id);
  });
  const view = await mount(<ModelRouteSettings status={status} disabled={false}
    setup={{} as never} queuePanel={{ current: null }} />);
  const select = view.container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("modelSettings.title")}"]`)!;
  expect(select.value).toBe(second.route_id);
  expect(document.activeElement).toBe(select);
  expect(view.container.querySelector("fieldset legend")?.textContent).toContain(i18n.t("deviceTargets.title"));
});

it("rejects a stale plan after a capabilities revision and requests a new plan", async () => {
  const { cpu, automatic, route, pkg } = fixture("flow-stale");
  const posts: Record<string, unknown>[] = [];
  const fetcher = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
    if (url !== BASE + "/engine/select") return Response.json({});
    const body = JSON.parse(String(init?.body));
    posts.push(body);
    return Response.json({ ...pkg, ...body, revision: route.revision, planId: "plan",
      requestedTargetId: automatic, plannedTargetId: cpu });
  });
  try {
    const view = await mount(<DeviceTargets route={route} pkg={pkg} disabled={false} />);
    const field = view.container.querySelector("fieldset")!;
    await act(async () => { field.querySelectorAll("input")[1].click(); });
    await act(async () => { field.querySelector("button")!.click(); });
    route.requestedTargetId = automatic;
    route.revision = pkg.revision = "new-revision";
    await view.rerender(<DeviceTargets route={{ ...route }} pkg={pkg} disabled={false} />);
    await act(async () => { field.querySelector("button")!.click(); });
    expect(posts).toHaveLength(2);
    expect(posts[1]).toEqual({ route_id: route.route_id, release_id: "one", targetId: automatic,
      session: {}, request: {}, mode: "plan" });
  } finally {
    fetcher.mockRestore();
  }
});

it("reports a refused confirmation and asks the owner to reread selection", async () => {
  const { cpu, automatic, route, pkg } = fixture("flow-refused");
  const posts: Record<string, unknown>[] = [];
  const fetcher = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
    if (url !== BASE + "/engine/select") return Response.json({});
    const body = JSON.parse(String(init?.body));
    posts.push(body);
    if (body.planId) return Response.json({ code: "busy", detail: "busy" }, { status: 409 });
    return Response.json({ ...pkg, ...body, revision: "rev", planId: "plan",
      requestedTargetId: automatic, plannedTargetId: cpu });
  });
  const reread = vi.fn();
  window.addEventListener(SELECTION_CHANGED, reread);
  try {
    const view = await mount(<DeviceTargets route={route} pkg={pkg} disabled={false} />);
    const field = view.container.querySelector("fieldset")!;
    await act(async () => { field.querySelectorAll("input")[1].click(); });
    await act(async () => { field.querySelector("button")!.click(); });
    expect(route.requestedTargetId).toBe(cpu);
    await view.rerender(<DeviceTargets route={{ ...route }} pkg={pkg} disabled={false} />);
    reread.mockClear();
    await act(async () => { field.querySelector("button")!.click(); });
    expect(posts).toHaveLength(2);
    expect(posts[1]).toEqual({ route_id: route.route_id, release_id: "one", targetId: automatic,
      session: {}, request: {}, revision: "rev", planId: "plan" });
    expect(field.querySelector('[role="alert"]')?.textContent).toContain(i18n.t("up08.busy"));
    expect(reread).toHaveBeenCalledTimes(1);
  } finally {
    window.removeEventListener(SELECTION_CHANGED, reread);
    fetcher.mockRestore();
  }
});

it("accepts a legacy route without a target selector or a request", async () => {
  const { route, pkg } = fixture("flow-legacy");
  const fetcher = vi.spyOn(globalThis, "fetch");
  try {
    const view = await mount(<DeviceTargets route={{ ...route, targets: undefined }} pkg={pkg} disabled={false} />);
    expect(view.container.querySelector("fieldset")).toBeNull();
    expect(fetcher).not.toHaveBeenCalled();
  } finally {
    fetcher.mockRestore();
  }
});
