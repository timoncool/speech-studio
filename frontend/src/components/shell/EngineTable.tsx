import { useTranslation } from "react-i18next";
import { Check, Download, Minus } from "lucide-react";
import { CLOUD_ENGINES, useEngines } from "../../lib/engines";
import { openSettings } from "../../lib/settingsNav";
import { assignmentText, useAssignments } from "../../lib/deviceStatus";
import { openDeviceTargets } from "../../lib/deviceTargets";

const yes = (on: boolean, label: string) => on
  ? <Check size={13} className="text-[var(--color-accent)]" aria-label={label} />
  : <Minus size={13} className="text-[var(--color-muted)]" aria-label={label} />;

/** What each voicing engine can do, read from the engines themselves, to choose one for a project. */
export default function EngineTable({ onDownload }: { onDownload?: (engineId: string) => void }) {
  const { t, i18n } = useTranslation();
  const mapping = useAssignments();
  const engines = useEngines();
  if (!engines) return <p className="text-[12px] text-[var(--color-muted)]">{t("engineTable.loading")}</p>;
  const head = "px-1.5 py-1.5 text-left align-bottom font-medium leading-tight text-[11px] text-[var(--color-muted)]";
  const cell = "px-1.5 py-1.5 align-top text-[11px]";
  const center = "px-1.5 py-1.5 align-top text-center tabnum";
  const yesCell = "px-1.5 py-1.5 align-top text-center";
  return (
    <div className="overflow-x-auto rounded-lg border border-[var(--color-border)]">
      <table className="w-full text-[11px]">
        <thead className="bg-[var(--color-surface-2)]">
          <tr>
            <th className={head}>{t("engineTable.engine")}</th>
            <th className={head}>{t("engineTable.where")}</th>
            <th className={head}>{t("engineTable.langs")}</th>
            <th className={head}>{t("engineTable.clone")}</th>
            <th className={head}>{t("engineTable.voices")}</th>
            <th className={head}>{t("engineTable.tags")}</th>
            <th className={head}>{t("engineTable.stress")}</th>
            <th className={head}>{t("engineTable.direction")}</th>
          </tr>
        </thead>
        <tbody>
          {engines.map((e) => {
            const cloud = CLOUD_ENGINES.includes(e.id);
            const tags = e.tags.reduce((n, [, values]) => n + values.length, 0);
            return (
              <tr key={e.id} className="border-t border-[var(--color-border)]">
                <td className={cell}>
                  <span className="font-medium whitespace-nowrap">{e.name}</span>
                  {e.unavailable && (
                    <button type="button" onClick={() => { if (onDownload) onDownload(e.id); else openSettings("models"); }} title={e.unavailable}
                      className="mt-0.5 inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md border border-[var(--color-border)] text-[11px] text-[var(--color-accent-2)] hover:border-[var(--color-accent)] transition-colors">
                      <Download size={11} />{t("engineTable.download")}
                    </button>
                  )}
                </td>
                <td className={cell}>
                  {cloud ? t("engineTable.cloud") : t("engineTable.local")}
                  {!cloud && mapping && mapping.assignments.map(row => row.model === e.id && row.route &&
                    <button key={row.route} type="button" className="block text-left text-accent-2 focus-visible:outline-2 focus-visible:outline-accent"
                      onClick={() => openDeviceTargets(row.route!)}>
                      {assignmentText(row, mapping.kinds, t, i18n.language)}
                    </button>)}
                </td>
                <td className={`${center} whitespace-nowrap`}>{e.languages.length ? (e.languages.length > 3 ? String(e.languages.length) : e.languages.join(", ")) : cloud ? t("engineTable.modelLangs") : t("engineTable.anyLang")}</td>
                <td className={yesCell}>{yes(e.clone !== "none", t("engineTable.clone"))}</td>
                <td className={center}>{e.presets.length || yes(false, t("engineTable.voices"))}</td>
                <td className={center}>{tags || yes(false, t("engineTable.tags"))}</td>
                <td className={yesCell}>{yes(e.reads.stress, t("engineTable.stress"))}</td>
                <td className={yesCell}>{yes(e.direction, t("engineTable.direction"))}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
