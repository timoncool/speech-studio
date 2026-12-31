import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Download, RefreshCw } from "lucide-react";
import { modes, reasonKey, requirementFor, type Quant, type ModeKey } from "../../lib/requirements";
import { SELECTION_CHANGED, type SetupStatus } from "../../lib/api";
import { fmtBytes } from "../../lib/format";
import ConfirmDialog from "../ConfirmDialog";
import Hint from "../Hint";

export default function SetupRequirements({ status, quant, disabled, start, activate }: {
  status: SetupStatus;
  quant?: Quant;
  disabled: boolean;
  start: (key: ModeKey, target?: string) => Promise<void>;
  activate?: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [asking, setAsking] = useState<ModeKey | null>(null);
  const rows = status.requirements;
  if (rows === undefined) return null;
  const keys: ModeKey[] = quant ? modes.map(mode => `qwen-${mode}:${quant}` as const) : ["supertonic"];
  return <div className="ml-3 min-w-0 wrap-anywhere border-l border-[var(--color-border)] pl-3">
    {keys.map(key => {
      const row = requirementFor(rows, key);
      const mode = modes.find(name => key.startsWith(`qwen-${name}:`));
      const label = t(`synthesisSetup.${mode === "base-ru" ? "ru" : mode ?? "supertonic"}`);
      const name = [label, quant, row?.backend].filter(Boolean).join(" · ");
      if (!row || row.state === "blocked") return <div key={key} data-requirement={key} className="py-1 text-[11px] text-[var(--color-warn)]">
        {name} · {t(`synthesisSetup.${reasonKey(row?.reason ?? null)}`)}
      </div>;
      const missing = row.parts.filter(p => p.missing);
      const parts = [...new Set(missing.map(p => t(`synthesisSetup.${p.role}`)))].join(", ");
      const partial = row.parts.some(p => !p.missing && !p.external);
      const action = partial ? t("synthesisSetup.repair") : t("setup.downloadOne");
      const size = fmtBytes(row.downloadBytes);
      const message = t("synthesisSetup.size", { size });
      const noVram = row.backend !== "cpu" && missing.some(p =>
        status.components.some(c => c.id === p.componentId && c.fitsVram === false));
      const free = status.freeBytes;
      const known = free !== null && Number.isSafeInteger(free) && free >= 0;
      const deficit = known ? Math.max(0, row.downloadBytes - free) : 0;
      return <div key={key} data-requirement={key} className="flex flex-wrap items-center gap-2 py-1 text-[11px]">
        <div className="min-w-0 flex-[1_1_12rem]">{name}
          {row.state === "missing" && <div className="text-[var(--color-muted)]">
            {t("synthesisSetup.missing", { parts })} · {size} <Hint text={message} />
            {noVram ? t("setup.noVram") : deficit > 0
              ? <p className="text-warn">{t("uxcomponents.space", { size: fmtBytes(deficit) })}{" "}
                  <button type="button" className="underline focus-visible:outline-2 focus-visible:outline-accent"
                    onClick={() => window.dispatchEvent(new Event(SELECTION_CHANGED))}>{t("up08.retry")}</button>
                </p>
              : !known && t("downloads.freeUnknown")}
          </div>}
        </div>
        {row.state === "ready" ? <>
          <span>{t("synthesisSetup.ready")}</span>
          {activate && quant && <button type="button" data-activate={key} disabled={disabled}
            className="text-[var(--color-accent-2)] disabled:opacity-40" onClick={activate}
            aria-label={t("synthesisSetup.activate") + " · " + name}>
            {t("synthesisSetup.activate")} {quant}
          </button>}
        </> :
          <button type="button" data-repair={key} disabled={disabled || noVram || deficit > 0} aria-label={action + " · " + name}
            className="inline-flex items-center gap-1 text-[var(--color-accent-2)] disabled:opacity-40" onClick={() => setAsking(key)}>
            {partial ? <RefreshCw size={12} /> : <Download size={12} />}{action}
          </button>}
        {asking === key && row.state === "missing" && <ConfirmDialog title={t("settings.dlTitle", { name })}
          message={message} confirmLabel={action} disabled={disabled || noVram || deficit > 0}
          onCancel={() => setAsking(null)} onConfirm={() => { setAsking(null); return start(key, row.target); }} />}
      </div>;
    })}
  </div>;
}
