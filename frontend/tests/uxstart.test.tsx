import { catalogueLanguages } from "../src/lib/setupCatalogue";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { DownloadJob, SetupComponent, SetupStatus } from "../src/lib/api";
import { mount, unmountAll } from "./support/mounted";

vi.mock("motion/react", () => ({ motion: { div: "div" } }));
const transport = vi.fn(async (url: string, init?: RequestInit) => {
  if (url.endsWith("/engine/presets")) return Response.json({
    current: "custom", presets: [{ id: "custom", title: "Custom", subtitle: "" }],
    hardware: { hasGpu: true, gpuName: "Test GPU", totalVramGb: 12, recommended: "cuda" },
  });
  if (url.includes("/v1/hub/state")) return Response.json({
    items: [], privacyError: null, local_only: false, news: { enabled: false },
    telemetry: { enabled: false, acknowledged: false, disabledByEnv: false, install: null },
  });
  if (init?.method === "POST") throw new Error(url);
  return Response.json({});
});
vi.stubGlobal("fetch", transport);
const { default: FirstRun } = await import("../src/components/setup/FirstRun");
const { default: i18n } = await import("../src/lib/i18n");
const { api } = await import("../src/lib/api");
const { fmtBytes } = await import("../src/lib/format");
const { useStore } = await import("../src/store");
const initial = useStore.getState();
const model: SetupComponent = {
  id: "ruaccent", name: "RUAccent", purpose: "Stress", delivery: "download", requirement: "required",
  installed: false, missing: ["model"], size: 4096, bytesOnDisk: 1024, spaceNeeded: 5120,
};
const job: DownloadJob = {
  id: "one", ids: [model.id], status: "downloading", phase: "download", downloaded: 0,
  total: 3072, speedBps: 0, waitingS: 0, parts: [], startedAt: 1, updatedAt: 1,
};
let status: SetupStatus;
beforeEach(() => {
  vi.stubGlobal("fetch", transport);
  transport.mockClear();
  status = {
    components: [model], updates: [], ready: false, downloadPending: 3072, driverOk: true,
    llamaBuild: "cpu", llamaNote: null, modelsDir: "models", freeBytes: 8192, active: null,
    gpu: { name: "Test GPU", nvidia: true, cuda13Ok: true, minDriver: 580, minCompute: "7.5", cards: [] },
  };
  vi.spyOn(api, "setupStatus").mockImplementation(async () => status);
  vi.spyOn(api, "setupDownload").mockResolvedValue({ download: job });
  vi.spyOn(api, "applyPreset");
});
afterEach(async () => {
  await unmountAll();
  useStore.setState(initial);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function button(label: string) {
  return [...document.querySelectorAll("button")].find(node => node.textContent?.trim() === label || node.getAttribute("aria-label") === label)!;
}

it("shows an automatic inventory check, not a folder prompt, until the first result", async () => {
  let finish!: (value: SetupStatus) => void;
  vi.mocked(api.setupStatus).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const { container } = await mount(<FirstRun />);
  expect(container.querySelector('[role="status"]')?.textContent).toContain(i18n.t("setup.checkingInventory"));
  expect(container.textContent).toContain(i18n.t("setup.inventoryNext"));
  expect(container.querySelector('[role="timer"]')).not.toBeNull();
  expect(button(i18n.t("settings.browseFolder"))).toBeUndefined();
  expect(api.setupDownload).not.toHaveBeenCalled();
  await act(async () => { finish(status); });
  expect(container.querySelector('[role="timer"]')).toBeNull();
  expect(button(i18n.t("settings.browseFolder"))).toBeDefined();
  expect(button(i18n.t("setup.download"))).toBeDefined();
});

it("keeps the current preset and exposes the net download and folder before advanced choices", async () => {
  const { container } = await mount(<FirstRun />);
  expect(container.textContent).toContain("Test GPU");
  expect(container.textContent).toContain(model.purpose);
  expect(container.textContent).toContain(fmtBytes(3072));
  expect(container.textContent).toContain(fmtBytes(5120));
  const preset = container.querySelector("select")!;
  expect(preset.value).toBe("custom");
  expect(preset.closest("details")).toBeNull();
  expect(api.applyPreset).not.toHaveBeenCalled();
  expect(api.setupDownload).not.toHaveBeenCalled();
  expect(button(i18n.t("settings.browseFolder")).closest("details")).toBeNull();
  const action = button(i18n.t("setup.download"));
  expect(action.closest("details")).toBeNull();
  action.focus();
  expect(document.activeElement).toBe(action);
  await act(async () => action.click());
  expect(api.setupDownload).toHaveBeenCalledExactlyOnceWith([model.id]);
  expect(api.applyPreset).not.toHaveBeenCalled();
});

it("updates only changed components, without mounting preset or key controls", async () => {
  status.updates = [{ id: model.id, name: model.name, reason: "New revision" }];
  status.components.push({ ...model, id: "extra", name: "Unrelated", requirement: "recommended" });
  const { container } = await mount(<FirstRun />);
  expect(container.querySelector("h1")!.textContent).toBe(i18n.t("setup.updateTitle"));
  expect(container.textContent).toContain("New revision");
  expect(container.textContent).not.toContain("Unrelated");
  expect(container.querySelector("select,input")).toBeNull();
  expect(api.setupDownload).not.toHaveBeenCalled();
  status = { ...status, ready: true, components: [], updates: [] };
  await act(async () => button(i18n.t("setup.download")).click());
  expect(api.setupDownload).toHaveBeenCalledExactlyOnceWith([model.id]);
  expect(container.textContent).not.toContain("New revision");
  expect(container.querySelector("select,input")).toBeNull();
  expect(button(i18n.t("setup.continue")).disabled).toBe(false);
});

it("distinguishes unknown transfer size from a known space deficit", async () => {
  status.components = [{ ...model, size: 0 }];
  status.freeBytes = 1024;
  const { container } = await mount(<FirstRun />);
  expect(container.textContent).toContain(i18n.t("uxstart.unknown"));
  expect(container.textContent).toContain(i18n.t("uxcomponents.space", { size: fmtBytes(4096) }));
  expect(button(i18n.t("setup.download")).disabled).toBe(true);
  expect(button(i18n.t("settings.browseFolder")).disabled).toBe(false);
  status = { ...status, freeBytes: null };
  await act(async () => button(i18n.t("up08.retry")).click());
  expect(container.textContent).toContain(i18n.t("downloads.freeUnknown"));
  expect(button(i18n.t("setup.download")).disabled).toBe(false);
});

it("refreshes lost status without resubmitting an accepted download", async () => {
  const { container } = await mount(<FirstRun />);
  vi.mocked(api.setupStatus).mockRejectedValueOnce(new Error("offline"));
  await act(async () => button(i18n.t("setup.download")).click());
  expect(container.textContent).toContain(i18n.t("uxstart.stale"));
  expect(container.textContent).not.toContain(i18n.t("setup.error"));
  expect(button(i18n.t("setup.download")).disabled).toBe(true);
  status = { ...status, active: job };
  await act(async () => button(i18n.t("uxdownloads.refresh")).click());
  expect(container.textContent).not.toContain(i18n.t("uxstart.stale"));
  expect(button(i18n.t("setup.download")).disabled).toBe(true);
  expect(api.setupDownload).toHaveBeenCalledTimes(1);
});

it("keeps the selection across category filters and submits only the chosen scenario", async () => {
  const optional = (id: string) => ({ ...model, id, name:id, requirement:"recommended" as const });
  status.components = [{...model,id:"core",name:"Core"},optional("sortformer"),optional("ruaccent"),optional("dpdfnet")];
  status.freeBytes = 1_000_000;
  const {container}=await mount(<FirstRun/>);
  const plan = [...container.querySelectorAll("button")].find(b=>b.textContent?.startsWith(i18n.t("startPlan.interview")))!;
  await act(async()=>plan.click());
  expect(plan.getAttribute("aria-pressed")).toBe("true");
  const manual=button(i18n.t("startPlan.manual"));
  const network=container.querySelector('button[aria-controls="setup-network-options"]')!;
  expect(network.className).toBe(manual.className);
  expect(network.getAttribute("aria-expanded")).toBe("false");
  expect(manual.getAttribute("aria-expanded")).toBe("false");
  expect(container.querySelector("#setup-manual-options")!.hasAttribute("hidden")).toBe(true);
  expect(container.querySelector("aside")!.textContent).toContain("sortformer");
  await act(async()=>manual.click());
  expect(manual.getAttribute("aria-expanded")).toBe("true");
  expect(button(i18n.t("startPlan.set")).getAttribute("aria-pressed")).toBe("true");
  const types=button(i18n.t("startPlan.types"));
  expect(types.getAttribute("aria-expanded")).toBe("false");
  await act(async()=>button(i18n.t("startPlan.all")).click());
  await act(async()=>types.click());
  expect(types.getAttribute("aria-expanded")).toBe("true");
  await act(async()=>button(i18n.t("startPlan.text")).click());
  expect(container.querySelector('input[aria-label="ruaccent"]')).not.toBeNull();
  expect(container.querySelector('input[aria-label="sortformer"]')).toBeNull();
  expect(api.setupDownload).not.toHaveBeenCalled();
  await act(async()=>button(i18n.t("setup.download")).click());
  expect(api.setupDownload).toHaveBeenCalledExactlyOnceWith(["core","sortformer"]);
});

it.each([
  ["essential", ["silero-vad"]],
  ["book", ["higgs", "ruaccent"]],
  ["interview", ["silero-vad", "sortformer", "wespeaker"]],
  ["voice", ["higgs", "wespeaker", "dpdfnet"]],
  ["live", ["higgs", "silero-vad", "smart-turn"]],
] as const)("downloads the actual %s plan plus the shared runtime", async (key, ids) => {
  status.components = [{...model,id:"higgs-engine"}, ...["higgs","ruaccent","silero-vad","sortformer","wespeaker","dpdfnet","smart-turn"]
    .map((id): SetupComponent => ({...model,id,name:id, requirement:id==="smart-turn" ? "optional" : "recommended"}))];
  status.freeBytes = 1_000_000;
  const {container}=await mount(<FirstRun/>);
  const plan = [...container.querySelectorAll("button")].find(b=>b.textContent?.startsWith(i18n.t(`startPlan.${key}`)))!;
  await act(async()=>plan.click());
  expect(plan.getAttribute("aria-pressed")).toBe("true");
  await act(async()=>button(i18n.t("setup.download")).click());
  expect(api.setupDownload).toHaveBeenCalledExactlyOnceWith(["higgs-engine", ...ids]);
});

it("offers Chinese alongside bundled languages and uses the package API without changing the scenario", async () => {
  const digest = "b".repeat(64);
  const row = {
    unitId:"tinyasr-zh", releaseId:"r1", variant:"q4_0", kind:"model", family:"audio", backend:"any",
    label:{en:"Chinese"}, digest, version:"1", selectedReleaseId:null, installedReleaseId:null,
    previousReleaseId:null, runningReleaseId:null, held:false, busy:false, restartRequired:false,
    reason:null, dependencies:[], downloadBytes:1234, actions:["install"],
  };
  Object.assign(status, { packages:[row,{...row,unitId:"tinyasr-en-ru-uk",installedReleaseId:"r1",selectedReleaseId:"r1",actions:["hold"]}] });
  const requests: unknown[]=[];
  vi.stubGlobal("fetch",async (url:string,init?:RequestInit) => {
    if (url.endsWith("/setup/catalogue")) return Response.json({digest,revision:1,check_status:"current"});
    if (url.endsWith("/setup/download")) {
      requests.push(JSON.parse(String(init?.body)));
      return Response.json({status});
    }
    return transport(url,init);
  });
  const {container}=await mount(<FirstRun/>);
  const picker=container.querySelector<HTMLButtonElement>('button[aria-label="'+i18n.t("tinyAsrLanguages.title")+'"]')!;
  expect(picker.getAttribute("aria-expanded")).toBe("false");
  await act(async()=>picker.click());
  const choices=container.querySelector('[role="group"][aria-label="'+i18n.t("tinyAsrLanguages.title")+'"]')!;
  expect(choices.querySelectorAll("input")).toHaveLength(2);
  const chinese=choices.querySelector<HTMLInputElement>('input[aria-label="'+new Intl.DisplayNames(i18n.language,{type:"language"}).of("zh")+'"]')!;
  await act(async()=>chinese.click());
  expect(chinese.checked).toBe(true);
  expect(picker.getAttribute("aria-expanded")).toBe("true");
  expect(requests).toEqual([]);
  const download=choices.parentElement!.parentElement!.querySelector<HTMLButtonElement>(":scope > button")!;
  expect(download.textContent).toContain(fmtBytes(1234));
  await act(async()=>download.click());
  expect(requests).toEqual([{package:{unitId:"tinyasr-zh",releaseId:"r1",variant:"q4_0",digest,action:"install",offline:false}}]);
  expect(api.setupDownload).not.toHaveBeenCalled();
});

it("finishes a verified upgrade once, with the selected new feature and no unrelated weights", async()=>{
  const done=vi.fn();
  const retire=vi.spyOn(api,"retireVerified").mockResolvedValue({freedBytes:17});
  const next={...model,id:"audio-new",name:"New narration",requirement:"optional" as const};
  const extra={...next,id:"unrelated",name:"Not featured"};
  status={...status,freeBytes:999999,components:[model,next,extra],updates:[{id:model.id,name:model.name,reason:"Updated"}]};
  const plan={show:true,added:new Set([next.id]),retired:[{path:"tdt/vocab.txt",size:17}],current:[]};
  const {container}=await mount(<FirstRun plan={plan} onFinished={done}/>);
  expect(container.textContent).toContain(next.name);
  expect(container.textContent).not.toContain(extra.name);
  expect(retire).not.toHaveBeenCalled();
  await act(async()=>container.querySelector<HTMLInputElement>('input[type=checkbox]')!.click());
  status={...status,ready:true,updates:[],components:[{...model,installed:true},{...next,installed:true},extra]};
  await act(async()=>button(i18n.t("upgrade.apply")).click());
  expect(api.setupDownload).toHaveBeenCalledExactlyOnceWith([model.id,next.id]);
  expect(retire).toHaveBeenCalledExactlyOnceWith(["tdt/vocab.txt"]);
  expect(done).toHaveBeenCalledTimes(1);
});

it("does not remove anything after a refused update", async()=>{
  const retire=vi.spyOn(api,"retireVerified");
  vi.mocked(api.setupDownload).mockRejectedValueOnce(new Error("offline"));
  status.updates=[{id:model.id,name:model.name,reason:"Updated"}];
  await mount(<FirstRun plan={{show:true,added:new Set(),current:[],retired:[{path:"old",size:7}]}}/>);
  await act(async()=>button(i18n.t("upgrade.apply")).click());
  expect(retire).not.toHaveBeenCalled();
});

it("discovers new features on an existing install, not on a clean start or the next unchanged launch", async()=>{
  const {detectUpgrade}=await import("../src/lib/upgrade");
  const inventory={ready:true,revision:5,components:[model],units:["new-voice"]};
  const fresh=detectUpgrade(inventory,null);
  expect(fresh.show).toBe(false);
  const changed=detectUpgrade(inventory,JSON.stringify(["base","rev:4"]));
  expect(changed.show).toBe(true);
  expect(changed.added.has("pkg:new-voice")).toBe(true);
  expect(changed.added.has(model.id)).toBe(true);
  expect(detectUpgrade(inventory,JSON.stringify(changed.current)).show).toBe(false);
});

it("loads the remote catalogue on setup and lists a new package before cloud keys without fetching weights", async()=>{
  const digest="a".repeat(64), next="c".repeat(64);
  const candidate={digest:next,revision:2,updated_at:"2026-12-01",overrides_count:1};
  const calls:string[]=[];
  const submitted:unknown[]=[];
  vi.stubGlobal("fetch",async (url:string,init?:RequestInit)=>{
    if(url.endsWith("/setup/catalogue")) return Response.json({digest,revision:1});
    if(url.endsWith("/setup/catalogue/check")) {calls.push("check");return Response.json({revision:1,candidate});}
    if(url.endsWith("/setup/catalogue/accept")){
      calls.push("accept");
      Object.assign(status,{packages:[{unitId:"new-unit",releaseId:"r1",variant:"test",kind:"model",family:"audio",backend:"any",
        label:{en:"Remote example"},digest:next,version:"1",selectedReleaseId:null,installedReleaseId:null,
        previousReleaseId:null,runningReleaseId:null,held:false,busy:false,restartRequired:false,
        reason:null,dependencies:[],downloadBytes:100,actions:["install"]}]});
      return Response.json(candidate);
    }
    if(url.endsWith("/setup/download")){
      submitted.push(JSON.parse(String(init?.body)));
      return Response.json({status});
    }
    if(url.includes("startup=2"))return Response.json({ready:false,revision:2});
    return transport(url,init);
  });
  const {container}=await mount(<FirstRun/>);
  await act(async()=>{await new Promise(resolve=>setTimeout(resolve,25))});
  expect(calls).toEqual(["check","accept"]);
  const view=container.textContent!;
  expect(view).toContain("Remote example");
  const remote = container.querySelector<HTMLInputElement>('input[aria-label="Remote example"]')!;
  const local = container.querySelector<HTMLInputElement>('input[aria-label="'+model.name+'"]')!;
  const card = (input: HTMLInputElement)=>input.closest("[data-setup-model]")!;
  expect(card(remote).className).toBe(card(local).className);
  expect(card(remote).querySelector("button")!.className).toBe(card(local).querySelector("button")!.className);
  expect(card(remote).textContent).toContain(i18n.t("setup.optional"));
  expect(card(local).textContent).toContain(i18n.t("setup.required"));
  await act(async()=>remote.click());
  expect(remote.checked).toBe(true);
  expect(container.querySelector("aside")!.textContent).toContain("Remote example");
  expect(view.indexOf(i18n.t("startPlan.keys"))).toBeGreaterThan(view.indexOf("Remote example"));
  expect(api.setupDownload).not.toHaveBeenCalled();
  await act(async()=>button(i18n.t("setup.download")).click());
  expect(api.setupDownload).toHaveBeenCalledExactlyOnceWith([model.id]);
  expect(submitted).toEqual([{package:{unitId:"new-unit",releaseId:"r1",variant:"test",digest:next,action:"install",offline:false}}]);
});

it("can keep verified legacy files during a required update",async()=>{
  const retire=vi.spyOn(api,"retireVerified");
  const done=vi.fn();
  status.updates=[{id:model.id,name:model.name,reason:"Updated"}];
  const {container}=await mount(<FirstRun onFinished={done} plan={{show:true,current:[],added:new Set(),retired:[{path:"old/file",size:7}]}}/>);
  const cleanup=container.querySelector<HTMLInputElement>("label input[type=checkbox]")!;
  expect(cleanup.checked).toBe(true);
  await act(async()=>cleanup.click());
  status={...status,ready:true,updates:[],components:[{...model,installed:true}]};
  await act(async()=>button(i18n.t("upgrade.apply")).click());
  expect(retire).not.toHaveBeenCalled();
  expect(done).toHaveBeenCalledTimes(1);
});

it("uses one revision for titles, groups and host-compatible engine releases, not source order",async()=>{
  const {setupCatalogue}=await import("../src/lib/setupCatalogue");
  const entry={unitId:"engine-x",releaseId:"new",kind:"engine",family:"audio",version:"2",variant:"gpu",backend:"cuda12",os:"windows",arch:"x86_64",order:2,label:{en:"Test Engine"},actions:["install"],downloadBytes:100,installedReleaseId:null} as unknown as import("../src/lib/componentUpdates").Release;
  const groups=new Map([[entry.unitId,[entry,{...entry,order:1,releaseId:"old"}]]]);
  status.listing={revision:4,items:{[model.id]:{title:{en:"Renamed"},family:"Speech",section:"live"},"engine-x":{family:"Engine"}}};
  const catalogue=setupCatalogue(status,groups,"en",4);
  const [speech,engine]=catalogue.components;
  expect(speech.name).toBe("Renamed");
  expect(catalogue.category(speech)).toBe("live");
  expect(catalogue.family(speech)).toBe("Speech");
  expect(catalogue.category(engine)).toBe("engines");
  expect(engine.purpose).toContain("Windows x64 · NVIDIA");
  expect(engine.name).toContain("CUDA 12");
  expect([...catalogue.releases.values()]).toEqual([entry]);
  expect(setupCatalogue(status,groups,"en",5).components[0].name).toBe(model.name);
});

it("downloads one chosen local assistant variant with its runner and never includes them by default",async()=>{
  const make=(id:string):SetupComponent=>({...model,name:id,id,requirement:"optional"});
  status.components=[make("gemma"),make("gemma-q5_0"),make("llama")];
  status.freeBytes=999_999;
  const {container}=await mount(<FirstRun/>);
  expect(container.querySelector("aside")!.textContent).not.toContain("llama");
  await act(async()=>button(i18n.t("startPlan.types")).click());
  await act(async()=>button(i18n.t("startPlan.assistant")).click());
  expect(container.textContent).toContain("OpenRouter");
  expect(container.textContent).toContain("llama.cpp");
  const direct=container.querySelector<HTMLButtonElement>('button[aria-label="'+i18n.t("setup.downloadOne")+': gemma-q5_0"]')!;
  expect(api.setupDownload).not.toHaveBeenCalled();
  await act(async()=>direct.click());
  expect(api.setupDownload).toHaveBeenCalledExactlyOnceWith(["gemma-q5_0","llama"]);
});

it("keeps two variants in one family and changing device does not start a download", async()=>{
  const digest="c".repeat(64);
  const releases=["cpu","cuda13"].map((backend,i)=>({
    unitId:"runtime-"+backend,releaseId:"v1",kind:"engine",family:"audio",backend,variant:"bundle-"+backend,
    os:"windows",arch:"x86_64",label:{en:"Example · "+backend},digest,version:"1",selectedReleaseId:null,
    installedReleaseId:null,previousReleaseId:null,runningReleaseId:null,held:false,busy:false,restartRequired:false,
    reason:null,dependencies:[],downloadBytes:1000+i*2000,actions:["install"],
  }));
  Object.assign(status,{packages:releases});
  vi.stubGlobal("fetch",async(url:string,init?:RequestInit)=>url.endsWith("/setup/catalogue")?
    Response.json({digest,revision:1,check_status:"current"}):transport(url,init));
  const {container}=await mount(<FirstRun/>);
  await act(async()=>button(i18n.t("startPlan.types")).click());
  await act(async()=>button(i18n.t("engineTable.engines")).click());
  expect(container.querySelectorAll("[data-setup-model]")).toHaveLength(1);
  expect(button(i18n.t("startPlan.auto")).getAttribute("aria-pressed")).toBe("true");
  expect(container.querySelector("[data-engine]")!.textContent).toContain("→ CUDA 13");
  expect(container.querySelector("[data-engine] input")).toBeNull();
  await act(async()=>button("CPU").click());
  expect(button(i18n.t("engineTable.engines")).textContent).toContain("1");
  expect(button("CPU").getAttribute("aria-pressed")).toBe("true");
  expect(container.querySelector("[data-engine]")!.textContent).toContain("CPU · Windows x64");
  expect(container.querySelector("aside")!.textContent).not.toContain("Example · CUDA");
  expect(api.setupDownload).not.toHaveBeenCalled();
});

it("counts a bundled plan runtime once while allowing an immediate download from its build card",async()=>{
  const digest="d".repeat(64);
  const runtime={...model,id:"higgs-engine",name:"Speech runtime",size:1200,spaceNeeded:1200,bytesOnDisk:0};
  status.components=[runtime];
  Object.assign(status,{packages:[{
    unitId:"timoncool-audiocpp-cuda13",releaseId:"v2",kind:"engine",family:"audio",backend:"cuda13",variant:"bundle-cuda13",
    os:"windows",arch:"x86_64",label:{en:"audio.cpp · CUDA 13"},digest,version:"2",selectedReleaseId:null,
    installedReleaseId:null,previousReleaseId:null,runningReleaseId:null,held:false,busy:false,restartRequired:false,
    reason:null,dependencies:[],downloadBytes:1200,actions:["install"],
  }]});
  vi.stubGlobal("fetch",async(url:string,init?:RequestInit)=>url.endsWith("/setup/catalogue")?
    Response.json({digest,revision:1,check_status:"current"}):transport(url,init));
  const {container}=await mount(<FirstRun/>);
  await act(async()=>button(i18n.t("startPlan.types")).click());
  await act(async()=>button(i18n.t("engineTable.engines")).click());
  expect(container.textContent).toContain(i18n.t("startPlan.included"));
  expect(container.querySelector("[data-engine] input")).toBeNull();
  expect(container.querySelector("aside")!.textContent).toContain(fmtBytes(1200));
  const direct=container.querySelector<HTMLButtonElement>('button[aria-label="'+i18n.t("setup.downloadOne")+': audio.cpp · CUDA 13"]')!;
  await act(async()=>direct.click());
  expect(api.setupDownload).toHaveBeenCalledExactlyOnceWith([runtime.id]);
});

it("selects one engine weight variant without submitting its siblings",async()=>{
  const make=(id:string):SetupComponent=>({...model,name:id,id,requirement:"optional"});
  status.components=[make("weights-a"),make("weights-b"),make("higgs-engine")];
  status.freeBytes=999_999;
  const detail={engine:"audio.cpp",family:"sample",title:"Sample",category:"tts",languages:["fr","en"],source:"https://huggingface.co/team/model"};
  status.inventory={"weights-a":detail,"weights-b":detail};
  const {container}=await mount(<FirstRun/>);
  expect(container.textContent).not.toContain("weights-a");
  await act(async()=>button(i18n.t("startPlan.all")).click());
  const radio=(id:string)=>container.querySelector<HTMLInputElement>('input[aria-label="'+id+'"]')!;
  await act(async()=>radio("weights-a").click());
  await act(async()=>radio("weights-b").click());
  expect(radio("weights-a").checked).toBe(false);
  expect(container.querySelectorAll('a[href="https://huggingface.co/team/model"]')).toHaveLength(3);
  await act(async()=>container.querySelector<HTMLButtonElement>('button[aria-label$=": weights-b"]')!.click());
  expect(api.setupDownload).toHaveBeenCalledExactlyOnceWith(["weights-b","higgs-engine"]);
});

it("starts with hardware and exposes both Drama engines in the editorial card",async()=>{
  const ids=["drama3","weights-drama_fp8","weights-fish_drama3_q3_experts_q8_backbone","higgs-engine"];
  status.components=ids.map(id=>({...model,name:id,id,requirement:"optional"}));
  status.freeBytes=100000;
  const detail={family:"fish_drama3",title:"Fish Audio Drama 3",category:"tts",languages:["auto"],source:"https://huggingface.co/fishaudio/drama-3"};
  status.inventory={[ids[1]]:{...detail,engine:"drama-rs"},[ids[2]]:{...detail,engine:"audio.cpp"}};
  const {container}=await mount(<FirstRun/>);
  expect(container.textContent!.indexOf(i18n.t("hwPreset.title"))).toBeLessThan(container.textContent!.indexOf(i18n.t("startPlan.scenarios")));
  expect(container.querySelector("aside select")).toBeNull();
  const variants=container.querySelector<HTMLInputElement>('input[type=radio][aria-label="drama3"]')!.closest("details")!;
  expect(variants.open).toBe(false);
  const family = variants.closest("[data-setup-family]")!;
  expect(family.querySelectorAll('[data-variant-mark="drama3"]')).toHaveLength(2);
  expect(family.querySelector('input[type="checkbox"]')?.parentElement).toBe(family);
  expect(variants.querySelector('input[type="radio"]:not([aria-label])')).toBeNull();
  expect(variants.querySelectorAll("input[type=radio][aria-label]")).toHaveLength(3);
  expect(variants.textContent).toContain("audio.cpp");
  expect(variants.textContent).toContain("drama-rs");
  await act(async()=>variants.querySelector<HTMLButtonElement>('button[aria-label$=": weights-drama_fp8"]')!.click());
  expect(api.setupDownload).toHaveBeenCalledExactlyOnceWith(ids.slice(0,2));
});

it("does not label a repository creation date as a model release",async()=>{
  const {setupCatalogue}=await import("../src/lib/setupCatalogue");
  status.components=[model,{...model,id:"alt"},{...model,id:"broken"}];
  status.listing={revision:4,items:{[model.id]:{release_date:"2025-08-14",published_at:"2025-08-04"},alt:{published_at:"2026-01-04"},broken:{release_date:"2026-02-30"}}};
  const result=setupCatalogue(status,null,"ru",4);
  expect(result.dates.get(model.id)).toEqual({value:"2025-08-14",release:true});
  expect(result.dates.get("alt")).toEqual({value:"2026-01-04",release:false});
  expect(result.dates.has("broken")).toBe(false);
});

it("shows the combined download, peak, free space and deficit before installation",async()=>{
  status.components=[{...model,id:"drama3",name:"Q4",requirement:"optional",size:23e9,bytesOnDisk:0,spaceNeeded:46e9},
    {...model,id:"weights-drama_fp8",name:"FP8",requirement:"optional",size:39e9,bytesOnDisk:0,spaceNeeded:78e9}];
  status.freeBytes=121e9;
  status.inventory={"weights-drama_fp8":{family:"fish_drama3",title:"Drama",category:"tts",engine:"drama-rs",languages:[],source:"https://huggingface.co/fishaudio/drama-3"}};
  const {container}=await mount(<FirstRun/>);
  const row=container.querySelector<HTMLButtonElement>('button[aria-label$=": FP8"]')!;
  expect(row.disabled).toBe(true);
  const details=row.closest("[data-setup-model]")!.querySelector("details")!;
  expect(details.open).toBe(false);
  const summary=details.querySelector("summary")!;
  for(const size of [124,3]) expect(summary.textContent).toContain(fmtBytes(size*1e9));
  await act(async()=>summary.click());
  expect(details.open).toBe(true);
  const text=details.querySelector("dl")!.textContent!;
  for(const size of [62,124,121,3]) expect(text).toContain(fmtBytes(size*1e9));
});

it("opens the data preview from the linked words, without changing consent",async()=>{
  const {container}=await mount(<FirstRun/>);
  const link=container.querySelector<HTMLButtonElement>('aside button[aria-haspopup="dialog"]')!;
  expect(container.querySelectorAll('aside input[type="checkbox"]')).toHaveLength(1);
  expect(link.closest("label")).toBeNull();
  const box=container.querySelector<HTMLInputElement>('aside input[type="checkbox"]')!;
  const checked=box.checked;
  await act(async()=>link.click());
  expect(box.checked).toBe(checked);
  expect(document.querySelector('[role="dialog"]')).not.toBeNull();
});

it("classifies the entire bundled inventory by task, not by distribution channel", async()=>{
  const {setupCatalogue}=await import("../src/lib/setupCatalogue");
  const {default:inventory}=await import("../../distribution/engine-inventory.json");
  status.components=inventory.map((entry,i)=>({...model,requirement:"optional" as const,id:"weight-"+i,name:entry.name}));
  status.inventory=Object.fromEntries(inventory.map((row,i)=>["weight-"+i,{...row,languages:row.languages??[],source:""}]));
  const catalog=setupCatalogue(status,null,"ru");
  const visible=new Set(catalog.components.map(c=>status.inventory![c.id].family));
  for(const id of ["ace_music","ace_step","yue2","ditto","moss_soundeffect","muscriptor"]) expect(visible.has(id)).toBe(false);
  for(const id of ["gradium_phonon","pocket_tts","qwen3_tts","qwen3_asr","mel_band_roformer"]) expect(visible.has(id)).toBe(true);
  expect(new Set(catalog.components.filter(c=>status.inventory![c.id].family.startsWith("qwen")).map(catalog.family))).toEqual(new Set(["Qwen"]));
  const moss=new Set<string>();
  for (const c of catalog.components) {
    const {family}=status.inventory![c.id];
    const task=catalog.category(c);
    if(task==="tools") expect(family).toBe("miocodec");
    if(family.startsWith("moss_")){
      expect(catalog.family(c)).toBe("MOSS");
      expect(task).toBe(family==="moss_soundeffect"?"generation":family==="moss_transcribe_diarize"?"asr":"tts");
      if(task==="tts") moss.add(catalog.variants.get(c.id)!);
    }
    if(task==="diar") expect(family).toMatch(/diar/);
    if(family.includes("forced_aligner")) expect(task).toBe("alignment");
    if(family==="smart_turn") expect(task).toBe("live");
  }
  expect(moss.size).toBe(5);
});

it("counts model cards instead of quants and filters by family in settings",async()=>{
  status.components=["higgs","higgs-q6_k","audio8"].map(id=>({...model,id,name:id==="audio8"?"Audio8":"Higgs Audio "+id}));
  const {container}=await mount(<FirstRun embedded/>);
  await act(async()=>button(i18n.t("startPlan.types")).click());
  const tts=button(i18n.t("startPlan.tts"));
  expect(tts.textContent).toContain("2");
  await act(async()=>tts.click());
  const family=button("Higgs Audio1");
  await act(async()=>family.click());
  expect(container.querySelectorAll("[data-setup-family]")).toHaveLength(1);
  expect(container.querySelector('[data-setup-model] input[aria-label="Audio8"]')).toBeNull();
  await act(async()=>family.click());
  expect(container.querySelector('[data-setup-model] input[aria-label="Audio8"]')).not.toBeNull();
});

it("offers the accelerator with its matching runtime even when the base has a higher catalogue order",async()=>{
  const digest="c".repeat(64);
  const base={unitId:"qwen3-tts-engine",releaseId:"v1",kind:"engine",family:"audio",backend:"cuda13",variant:"bundle-cuda13",
    os:"windows",arch:"x86_64",label:{en:"Qwen3-TTS · runtime"},digest,version:"1",selectedReleaseId:null,order:2,
    installedReleaseId:null,previousReleaseId:null,runningReleaseId:null,held:false,busy:false,restartRequired:false,
    reason:null,dependencies:[],downloadBytes:3565914,actions:["install"]};
  Object.assign(status,{packages:[base,{...base,unitId:"qwen3-tts-cuda13",order:1,downloadBytes:145755482,
    dependencies:[{unitId:base.unitId,releaseId:base.releaseId,variant:base.variant}]}]});
  vi.stubGlobal("fetch",async(url:string,init?:RequestInit)=>url.endsWith("/setup/catalogue")?
    Response.json({digest,revision:1,check_status:"current"}):transport(url,init));
  const {container}=await mount(<FirstRun embedded/>);
  await act(async()=>button(i18n.t("startPlan.types")).click());
  await act(async()=>button(i18n.t("engineTable.engines")).click());
  const engine=container.querySelector("[data-engine]")!;
  expect(engine.textContent).toContain(fmtBytes(145755482));
  expect(engine.querySelectorAll('[role="group"] button')).toHaveLength(2);
});

it("keeps the interface language first even when searching for another language",()=>{
  expect(catalogueLanguages(["en","ru","zh","auto","ru"],"ru-RU",code=>code==="zh")).toEqual(["русский","китайский","английский"]);
  expect(catalogueLanguages(["ru","en","zh"],"en-US")[0]).toBe("English");
  expect(catalogueLanguages(["en","zh-Hans"],"zh-CN")[0]).toContain("中文");
  expect(catalogueLanguages(["en","de"],"ru")).not.toContain("русский");
});

it("filters the shared catalogue by spoken language and restores all cards on deselect",async()=>{
  status.components=["higgs","mat-tts-v3"].map(id=>({...model,id,name:id}));
  const {container}=await mount(<FirstRun embedded/>);
  await act(async()=>button(i18n.t("startPlan.types")).click());
  const tags=container.querySelector('[role="group"][aria-label="'+i18n.t("startPlan.languages")+'"]')!;
  const en=Array.from(tags.querySelectorAll("button")).find(b=>b.textContent?.startsWith("EN"))!;
  expect(container.querySelector('input[aria-label="mat-tts-v3"]')).not.toBeNull();
  await act(async()=>en.click());
  expect(en.getAttribute("aria-pressed")).toBe("true");
  expect(container.querySelector('input[aria-label="mat-tts-v3"]')).toBeNull();
  await act(async()=>en.click());
  expect(container.querySelector('input[aria-label="mat-tts-v3"]')).not.toBeNull();
});

it("maps audited purposes and original cards including native catalogue aliases", async()=>{
  const {setupCatalogue}=await import("../src/lib/setupCatalogue");
  const {default:inventory}=await import("../../distribution/engine-inventory.json");
  const {default:links}=await import("../src/lib/speechModelSources.json");
  const {default:purposes}=await import("../src/lib/speechModelPurposes.json");
  const id=(variant:string)=>variant==="voxcpm2_q8_0"?"voxcpm2":"weights-"+variant;
  const rows=inventory.filter(row=>row.family!=="smart_turn" && row.variant!=="voxcpm2_q8_0");
  status.components=[...rows.map(row=>id(row.variant)),"smart-turn","voxcpm2"].map(key=>({...model,id:key,requirement:"optional" as const}));
  status.inventory=Object.fromEntries(rows.map(row=>[id(row.variant),{...row,languages:row.languages??[],source:""}]));
  const catalog=setupCatalogue(status,null,"ru");
  expect(Object.entries(links).filter(([key,url])=>catalog.sources.get(id(key))!==url)).toEqual([]);
  for(const key of ["voxcpm2",...rows.filter(r=>r.family==="voxcpm2").map(r=>id(r.variant))]){
    expect(catalog.languages.get(key)).toHaveLength(30);
    expect(catalog.languages.get(key)).toContain("ru");
  }
  const descriptions=new Set(catalog.descriptions.values());
  expect(Object.keys(purposes).filter(key=>!descriptions.has(purposes[key as keyof typeof purposes]))).toEqual([]);
});
