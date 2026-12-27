import { useRef, type ReactNode } from "react";
import { useDialogFocus } from "../../lib/dialogFocus";

export default function TransferDialog({ children, sessionKey }: { children: ReactNode; sessionKey?: string }) {
  const ref = useRef<HTMLDivElement>(null);
  useDialogFocus(ref, true, sessionKey);
  return <div className="fixed inset-0 z-[70] grid place-items-center glass-scrim anim-fade" onClick={e => e.stopPropagation()}>
    <div ref={ref} role="dialog" tabIndex={-1} aria-modal="true" aria-labelledby="voice-transfer-title"
      onClick={e => e.stopPropagation()}
      className="w-[min(94vw,500px)] max-h-[90vh] space-y-4 overflow-y-auto rounded-xl glass-panel anim-pop p-5">
      {children}
    </div>
  </div>;
}
