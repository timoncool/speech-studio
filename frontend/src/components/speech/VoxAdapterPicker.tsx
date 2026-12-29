import { useTranslation } from "react-i18next";
import { RefreshCw } from "lucide-react";
import { named } from "../../lib/a11y";
import type { VoxChoice } from "../../lib/speech";
import { useVoxLibrary, type VoxParent } from "../../lib/voxAdapterChoice";

export default function VoxAdapterPicker({ pid, value, parent, onChange }: {
  pid: string; value?: VoxChoice; parent?: VoxParent; onChange: (choice: VoxChoice) => void;
}) {
  const { t, i18n } = useTranslation();
  const { library, reload } = useVoxLibrary(pid);
  const catalog = typeof library === "object" ? library : null;
  const inherited = !value || value.mode === "inherit";
  const effective = inherited ? parent?.choice : value;
  const id = effective?.mode === "use" ? effective.adapter_id : undefined;
  const current = catalog?.versions.find(a => a.adapter_id === id);
  const scale = effective?.mode === "use" ? effective.scale ?? 1 : 1;
  const scalable = catalog?.scalable && current?.can_scale === true;
  const unavailable = id && (!current || (!scalable && scale !== 1));
  const selected = inherited ? (parent ? "inherit" : "off") : value.mode === "use" ? "use:" + value.adapter_id : "off";
  return (
    <div className="my-2 min-w-0 space-y-1 text-[12px] wrap-anywhere">
      <div className="flex items-end gap-1">
        <label className="min-w-0 flex-1">{t("voxuse.label")}
          <select className="block w-full min-w-0 rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] p-2 focus-visible:outline" value={selected}
            onChange={event => {
              const key = event.target.value;
              if (key === "inherit" || key === "off") onChange({ mode: key });
              else {
                const version = catalog?.versions.find(a => "use:" + a.adapter_id === key);
                if (version) onChange({ mode: "use", adapter_id: version.adapter_id });
              }
            }}>
            {parent && <option value="inherit">{t("voxuse.inherit")}</option>}
            <option value="off">{t("voxuse.off")}</option>
            {!inherited && id && !current && <option disabled value={selected}>{id}</option>}
            {catalog?.versions.map(a => <option key={a.adapter_id} value={"use:" + a.adapter_id}>
              {catalog.loader} · {a.adapter_id}
            </option>)}
          </select>
        </label>
        <button type="button" className="rounded-md p-2 hover:bg-[var(--color-surface-2)] focus-visible:outline" onClick={reload} {...named(t("voxuse.refresh"))}><RefreshCw size={16} /></button>
      </div>
      <p>{inherited && parent ? t(`voxuse.${parent.source}`) : t("voxuse.local")} · {id ?? t("voxuse.off")}</p>
      {catalog?.loader && <p>{t("voxuse.installed", { loader: catalog.loader, versions: catalog.versions.map(a => a.adapter_id).join(", ") })}</p>}
      {library === null ? <p role="status">{t("voxuse.loading")}</p>
        : typeof library === "string" ? <p role="alert">{t(`voxuse.${library}`)}</p>
        : (!library.versions.length || unavailable) && <p role="alert" className="text-[var(--color-warn)]">{t("voxuse.unavailable")}</p>}
      {scalable && value?.mode === "use" && <label className="block">{t("voxuse.scale")} · {scale.toLocaleString(i18n.language)}
        <input type="range" className="block w-full accent-[var(--color-accent)]" min={0} max={2} step={0.05} value={scale}
          onChange={event => onChange({ ...value, scale: Number(event.target.value) })} />
      </label>}
    </div>
  );
}
