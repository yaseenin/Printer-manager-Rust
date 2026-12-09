import { useMemo, useState } from "react";

type Consumable = {
  machine_id: number;
  code: string;
  name: string;
  category: string;
  last_counter: number;
  note: string;
};

type ConsumableMachineCardProps = {
  machineName: string;
  ip: string;
  currentCounter: number;
  items: Consumable[];
  busyKey: string | null;
  formatNumber: (value?: number) => string;
  onNote: (item: Consumable) => void;
  onAction: (item: Consumable, action: "Replaced" | "Serviced") => void;
  onRefresh: () => void;
};

const categoryLabels: Record<string, string> = {
  toner: "TONERS",
  drum: "DRUM SYSTEM",
  developer: "DEVELOPER SYSTEM",
  laser: "LASER / IMAGING CLEAN",
  transfer: "TRANSFER SYSTEM",
  fuser: "FUSER SYSTEM",
  roller: "FEED & MEDIA ROLLERS",
  waste: "WASTE & CLEANING",
};
const friendlyCategory = (category: string) =>
  categoryLabels[category?.toLowerCase()] ?? (category || "OTHER").toUpperCase();

export default function ConsumableMachineCard({
  machineName,
  ip,
  currentCounter,
  items,
  busyKey,
  formatNumber,
  onNote,
  onAction,
  onRefresh,
}: ConsumableMachineCardProps) {
  const categories = useMemo(
    () => Array.from(new Set(items.map(item => friendlyCategory(item.category)))).sort(),
    [items],
  );
  const [category, setCategory] = useState("ALL CATEGORIES");
  const [selectedCode, setSelectedCode] = useState(items[0]?.code ?? "");
  const visibleItems = useMemo(
    () => category === "ALL CATEGORIES"
      ? items
      : items.filter(item => friendlyCategory(item.category) === category),
    [items, category],
  );
  const selected = visibleItems.find(item => item.code === selectedCode) ?? visibleItems[0];
  const actionKey = selected ? selected.machine_id + "-" + selected.code : "";
  const used = selected ? Math.max(0, currentCounter - selected.last_counter) : 0;

  function changeCategory(value: string) {
    setCategory(value);
    const nextItems = value === "ALL CATEGORIES"
      ? items
      : items.filter(item => friendlyCategory(item.category) === value);
    setSelectedCode(nextItems[0]?.code ?? "");
  }

  return (
    <article className="consumable-machine-card">
      <div className="consumable-machine-heading">
        <div>
          <span className="eyebrow">PRINTER INVENTORY</span>
          <h3>{machineName}</h3>
          <small>{ip || "IP not available"}</small>
        </div>
        <div className="consumable-current-counter">
          <span>Current Counter</span>
          <strong>{formatNumber(currentCounter)}</strong>
        </div>
      </div>

      <div className="consumable-machine-controls">
        <label className="consumable-machine-field">
          <span>Category</span>
          <select value={category} onChange={event => changeCategory(event.target.value)}>
            <option value="ALL CATEGORIES">ALL CATEGORIES</option>
            {categories.map(value => <option key={value} value={value}>{value}</option>)}
          </select>
        </label>
        <label className="consumable-machine-field">
          <span>Consumable</span>
          <select
            value={selected?.code ?? ""}
            onChange={event => setSelectedCode(event.target.value)}
            disabled={!visibleItems.length}
          >
            {categories
              .filter(group => category === "ALL CATEGORIES" || group === category)
              .map(group => {
                const groupItems = visibleItems.filter(item => friendlyCategory(item.category) === group);
                return (
                  <optgroup label={group} key={group}>
                    {groupItems.map(item => <option value={item.code} key={item.code}>{item.name}</option>)}
                  </optgroup>
                );
              })}
          </select>
        </label>
      </div>

      <div className="consumable-machine-info">
        <div><span>Used clicks</span><strong>{selected ? formatNumber(used) : "—"}</strong></div>
        <div><span>Last changed counter</span><strong>{selected ? formatNumber(selected.last_counter) : "—"}</strong></div>
        <div className="consumable-machine-note"><span>Note</span><strong>{selected?.note?.trim() || "—"}</strong></div>
      </div>

      <div className="consumable-machine-actions">
        <button className="secondary-button" disabled={!selected} onClick={() => selected && onNote(selected)}>Edit Note</button>
        <button className="primary-button" disabled={!selected || busyKey === actionKey} onClick={() => selected && onAction(selected, "Replaced")}>
          {busyKey === actionKey ? "Saving…" : "Mark Replaced"}
        </button>
        <button className="secondary-button" disabled={!selected || busyKey === actionKey} onClick={() => selected && onAction(selected, "Serviced")}>Mark Serviced</button>
        <button className="secondary-button" onClick={onRefresh}>Refresh Machine</button>
      </div>
    </article>
  );
}
