import { useContext, useRef } from "react";
import { ActingContext } from "./editor";
import { historicalTake } from "./managedTake";
import type { Take } from "../speech";
import HistoryControls from "../../components/performance/HistoryControls";

export function useHistoricalTakes(pid: string, revision?: number) {
  const editor = useContext(ActingContext);
  const activeRef = useRef<(() => void) | null>(null);
  function controls(bid: string, row: Pick<Take, "n" | "file" | "created">, managed: boolean) {
    if (!editor || editor.pid !== pid || (revision !== undefined && revision !== editor.revision)) return;
    const scope = editor.scopes.get(bid);
    const driver = scope?.audition;
    if (!driver || driver.pid !== pid || driver.block.id !== bid || !scope.role || scope.source === "off") return;
    const matches = driver.block.takes.filter(item => item.n === row.n);
    const take = matches[0];
    if (matches.length !== 1 || take.file !== row.file || take.created !== row.created) return;
    const source = historicalTake(driver, editor.revision, scope.role, take);
    if (!source) return;
    return <HistoryControls key={JSON.stringify([pid, editor.revision, bid, take.n, take.file, take.created, scope.role])}
      activeRef={activeRef} source={source} driver={driver} take={take} managed={managed && scope.linkedTakes.includes(take.n)} />;
  }
  return { controls, stop: () => activeRef.current?.() };
}
