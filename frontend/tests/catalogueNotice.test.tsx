import {act} from "react";
import {afterEach, expect, it, vi} from "vitest";
import {mount} from "./support/mounted";
import CatalogueNotice from "../src/components/setup/CatalogueNotice";
import {api,postCoded} from "../src/lib/api";

vi.mock("../src/lib/api",()=>({api:{setupReadiness:vi.fn()},postCoded:vi.fn()}));
vi.mock("../src/components/setup/FirstRun",()=>({default:()=> <div>review</div>}));
vi.mock("react-i18next",()=>({useTranslation:()=>({t:(key:string)=>key})}));
const offer={revision:7,digest:"a".repeat(64),updated_at:"2026-12-31T00:00:00Z",overrides_count:1};
afterEach(()=>{vi.useRealTimers();vi.resetAllMocks()});
it.each([true,false])("stages metadata only, opens only a matching signed catalogue: %s",async match=>{
  vi.useFakeTimers();
  vi.mocked(postCoded).mockResolvedValueOnce({revision:6,candidate:offer})
    .mockResolvedValueOnce({...offer,digest:match?offer.digest:"b".repeat(64)});
  vi.mocked(api.setupReadiness).mockResolvedValue({ready:true, revision:7});
  const {container}=await mount(<CatalogueNotice/>);
  await act(async()=>{await vi.advanceTimersByTimeAsync(2500)});
  expect(postCoded).toHaveBeenCalledExactlyOnceWith("/setup/catalogue/check",{offline:false});
  expect(container.textContent).toContain("upgrade.notice");
  await act(async()=>container.querySelector("button")!.click());
  expect(postCoded).toHaveBeenLastCalledWith("/setup/catalogue/accept",{revision:7,digest:offer.digest});
  expect(api.setupReadiness).toHaveBeenCalledTimes(match?1:0);
  expect(container.textContent).toContain(match?"review":"upgrade.failed");
});
