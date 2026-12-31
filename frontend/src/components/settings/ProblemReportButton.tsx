import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { Bug } from "lucide-react";
import { api, type GpuReport } from "../../lib/api";
import ProblemReportDialog from "./ProblemReportDialog";

type Props = { label: string; className: string; gpu?: GpuReport | null };

// A report can be opened inside a scrolling settings panel, over Help, or from an inline error.
// Keep it outside their clipping and stacking contexts, but retain the draft on dismissal.
export default function ProblemReportButton({ label, className, gpu }: Props) {
  const [open, setOpen] = useState<boolean | null>(null);
  const [detected, setDetected] = useState<GpuReport | null>(null);
  useEffect(() => {
    if (!open || gpu !== undefined) return;
    let current = true;
    api.setupStatus().then(
      status => { if (current) setDetected(status.gpu); },
      () => { if (current) setDetected(null); },
    );
    return () => { current = false; };
  }, [gpu, open]);

  return (
    <>
      <button type="button" className={className} aria-haspopup="dialog" onClick={event => { event.stopPropagation(); setOpen(true); }}>
        <Bug size={14} aria-hidden="true" />{label}
      </button>
      {open !== null && createPortal(
        <ProblemReportDialog open={open} onClose={() => setOpen(false)} gpu={gpu === undefined ? detected : gpu} />,
        document.body,
      )}
    </>
  );
}
