import { useId } from "react";
import { Loader2, type LucideIcon } from "lucide-react";

// Строка таблицы настроек: иконка, название, пояснение и тумблер (role="switch").
export default function SettingSwitch({ icon: Icon, label, hint, tip, on, busy = false, disabled = false, onToggle }: {
  icon: LucideIcon; label: string; hint: string; tip?: string; on: boolean; busy?: boolean; disabled?: boolean; onToggle: () => void;
}) {
  const labelId = useId();
  const hintId = useId();
  return (
    <div className="grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-2 gap-y-1 @[320px]:flex @[320px]:gap-3 px-3 py-2.5" title={tip}>
      <Icon size={15} className="shrink-0 text-[var(--color-accent-2)]" />
      <div className="contents @[320px]:block min-w-0 flex-1">
        <div id={labelId} className="text-[13px] font-medium">{label}</div>
        <div id={hintId} className="row-start-2 col-span-full text-[11px] leading-snug text-[var(--color-muted)]">{hint}</div>
      </div>
      <div className="flex shrink-0 items-center gap-2">
        {busy && <Loader2 size={13} className="shrink-0 animate-spin text-[var(--color-muted)]" />}
        <button type="button" role="switch" aria-checked={on} aria-labelledby={labelId} aria-describedby={hintId}
          onClick={onToggle} disabled={disabled}
          className={`relative w-9 h-5 rounded-full transition-colors motion-reduce:transition-none shrink-0 disabled:opacity-60 ${on ? "bg-[var(--color-accent)]" : "bg-[var(--color-surface-2)] border border-[var(--color-border)]"}`}>
          <span className={`absolute top-1/2 -translate-y-1/2 w-4 h-4 rounded-full transition-all motion-reduce:transition-none ${on ? "left-[18px] bg-[var(--color-on-accent)]" : "left-0.5 bg-[var(--color-muted)]"}`} />
        </button>
      </div>
    </div>
  );
}
