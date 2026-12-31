export type UmsCommand = "ums_status" | "ums_pick" | "ums_open";
type UmsState = "found" | "missing" | "starting" | "cancelled" | "unavailable";

export async function umsDesktop(command: UmsCommand): Promise<UmsState> {
  const bridge = (window as Window & {
    __TAURI_INTERNALS__?: { invoke: (name: UmsCommand) => Promise<{ state: UmsState }> };
  }).__TAURI_INTERNALS__;
  if (typeof bridge?.invoke !== "function") return "unavailable";
  const result = await bridge.invoke(command);
  switch (result?.state) {
    case "found":
    case "missing":
    case "starting":
    case "cancelled":
    case "unavailable":
      return result.state;
    default:
      return "unavailable";
  }
}
