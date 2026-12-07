import { useMemo, useState } from "react";

type Section = "Overview" | "Printers" | "Analytics" | "Reports" | "Consumables" | "Settings";
type FleetFilter = "All" | "Online" | "Offline";
type SortMode =
  | "Selected day clicks high→low"
  | "Selected day clicks low→high"
  | "Online first"
  | "Offline first"
  | "By Name A→Z"
  | "By Name Z→A";

type TonerLevel = { level: number; status: "ok" | "low" | "critical" };
type TrayInfo = { name: string; status: string; sheets: number };
type Printer = {
  id: number;
  name: string;
  ip: string;
  brand: string;
  model: string;
  serial?: string;
  isColor: boolean;
  online: boolean | null;
  lastSeen?: string;
  totalPages?: number;
  todayClicks?: number;
  yesterdayClicks?: number;
  alerts: string[];
  toner: Partial<Record<"black" | "cyan" | "magenta" | "yellow", TonerLevel>>;
  trays: TrayInfo[];
};

const sections: Section[] = ["Overview", "Printers", "Analytics", "Reports", "Consumables", "Settings"];
const sortModes: SortMode[] = [
  "Selected day clicks high→low",
  "Selected day clicks low→high",
  "Online first",
  "Offline first",
  "By Name A→Z",
  "By Name Z→A",
];

// The list remains empty until the Rust database and monitoring commands are connected.
// Do not insert demo printers or fabricated counter/status values here.
const printers: Printer[] = [];

function formatNumber(value?: number) {
  return value === undefined ? "—" : value.toLocaleString();
}

function PrinterTile({ printer }: { printer: Printer }) {
  const tonerEntries = Object.entries(printer.toner);
  return (
    <article className="printer-card">
      <div className="printer-card-header">
        <div className="printer-icon" aria-hidden="true">▤</div>
        <div className="printer-identity">
          <h3 title={printer.name}>{printer.name || "Unnamed"}</h3>
          <p>{[printer.brand, printer.model].filter(Boolean).join(" ") || "Printer model not specified"}</p>
          <p>IP: {printer.ip}</p>
          <p>SN: {printer.serial || "Not available"}</p>
          <span className={printer.online === null ? "printer-status checking" : printer.online ? "printer-status online" : "printer-status offline"}>
            {printer.online === null ? "Checking" : printer.online ? "Online" : "Offline"}
          </span>
          {!printer.online && printer.lastSeen && <small className="last-seen">Last: {printer.lastSeen}</small>}
        </div>
        <div className="day-counters">
          <strong>{formatNumber(printer.todayClicks)}</strong><span>Today</span>
          <b>{formatNumber(printer.yesterdayClicks)}</b><span>Yesterday</span>
        </div>
      </div>
      <div className="printer-details">
        <div className="detail-row"><span>Device</span><strong>{printer.online === null ? "Checking…" : printer.online ? "Running" : "Offline"}</strong></div>
        <div className="detail-row"><span>Total impressions</span><strong>{formatNumber(printer.totalPages)}</strong></div>
        <div className="detail-section">
          <h4>Alerts</h4>
          {printer.alerts.length ? printer.alerts.slice(0, 3).map((alert, index) => <p className="alert-line" key={index}>⚠ {alert}</p>) : <p className="muted-line">No reported errors</p>}
          {printer.alerts.length > 3 && <p className="muted-line">+{printer.alerts.length - 3} more</p>}
        </div>
        {tonerEntries.length > 0 && <div className="detail-section">
          <h4>Toner</h4>
          <div className="toner-list">{tonerEntries.map(([color, info]) => (
            <span className={`toner-chip toner-${info.status}`} key={color}>{color}: {info.level}%</span>
          ))}</div>
        </div>}
        {printer.trays.length > 0 && <div className="detail-section">
          <h4>Paper trays</h4>
          {printer.trays.map((tray) => <p className="tray-line" key={tray.name}>{tray.name}: {tray.status === "ok" ? `${tray.sheets} sheets` : tray.status}</p>)}
        </div>}
      </div>
    </article>
  );
}

function FleetWorkspace() {
  const [filter, setFilter] = useState<FleetFilter>("All");
  const [sort, setSort] = useState<SortMode>("Selected day clicks high→low");
  const visiblePrinters = useMemo(() => {
    const result = printers.filter((printer) =>
      filter === "All" || (filter === "Online" ? printer.online === true : printer.online === false)
    );
    result.sort((a, b) => {
      switch (sort) {
        case "Online first": return Number(b.online === true) - Number(a.online === true) || a.name.localeCompare(b.name);
        case "Offline first": return Number(b.online === false) - Number(a.online === false) || a.name.localeCompare(b.name);
        case "By Name A→Z": return a.name.localeCompare(b.name);
        case "By Name Z→A": return b.name.localeCompare(a.name);
        case "Selected day clicks low→high": return (a.todayClicks ?? -1) - (b.todayClicks ?? -1);
        default: return (b.todayClicks ?? -1) - (a.todayClicks ?? -1);
      }
    });
    return result;
  }, [filter, sort]);

  return (
    <>
      <section className="fleet-toolbar">
        <div className="toolbar-title"><span className="eyebrow">DEVICE FLEET</span><h2>Printer overview</h2></div>
        <button className="refresh-button" type="button" disabled title="Available after database and monitoring integration">↻ Refresh</button>
      </section>
      <section className="summary-card">
        <div className="summary-heading"><div><span className="eyebrow">PRINT ACTIVITY</span><h3>Daily impressions</h3></div><span className="summary-period">Last 7 days · Monday view will use 14 days</span></div>
        <div className="summary-empty">Daily totals will appear here after the existing SQLite history is connected.</div>
      </section>
      <section className="fleet-controls">
        <div className="filter-group" aria-label="Filter printers">
          {(["All", "Online", "Offline"] as FleetFilter[]).map((value) => (
            <button key={value} type="button" className={filter === value ? "filter-button selected" : "filter-button"} onClick={() => setFilter(value)}>{value}</button>
          ))}
        </div>
        <label className="sort-control">Sort by
          <select value={sort} onChange={(event) => setSort(event.target.value as SortMode)}>
            {sortModes.map((mode) => <option key={mode}>{mode}</option>)}
          </select>
        </label>
        <span className="device-count">{visiblePrinters.length} devices</span>
      </section>
      {visiblePrinters.length ? <section className="printer-grid">{visiblePrinters.map((printer) => <PrinterTile key={printer.id} printer={printer} />)}</section> : (
        <section className="empty-fleet">
          <div className="empty-printer-icon">▤</div>
          <h3>No printer records loaded</h3>
          <p>The dashboard layout and printer tile fields are in place. The next step is connecting the existing <code>machines</code>, <code>machine_counters</code> and analytics tables without changing their data.</p>
          <span className="database-state"><i /> Database not connected · No live polling</span>
        </section>
      )}
    </>
  );
}

function PlaceholderSection({ section }: { section: Exclude<Section, "Overview" | "Printers"> }) {
  const descriptions: Record<typeof section, string> = {
    Analytics: "Historical activity, peak periods and machine-level analytics will be migrated from the existing analytics tables.",
    Reports: "Daily reports and export workflows will be migrated with their current calculations and formats.",
    Consumables: "Consumable inventory and usage history will remain connected to the separate consumables database.",
    Settings: "Application settings and printer configuration will be migrated without changing existing behavior.",
  };
  return <section className="empty-fleet section-placeholder"><div className="eyebrow">{section.toUpperCase()}</div><h2>{section} workspace</h2><p>{descriptions[section]}</p><span className="database-state"><i /> Not migrated yet</span></section>;
}

export default function App() {
  const [activeSection, setActiveSection] = useState<Section>("Overview");
  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand"><div className="brand-mark">P</div><div><div className="brand-title">Printer Manager</div><div className="brand-subtitle">LOCAL FLEET CONTROL</div></div></div>
        <div className="nav-label">WORKSPACE</div>
        <nav aria-label="Main navigation">
          {sections.map((section) => <button className={activeSection === section ? "nav-item active" : "nav-item"} key={section} onClick={() => setActiveSection(section)} type="button"><span className="nav-indicator" />{section}</button>)}
        </nav>
        <div className="sidebar-footer"><span className="status-dot" />Rust engine · Not connected</div>
      </aside>
      <main className="main-content">
        <header className="topbar"><div><div className="eyebrow">PRINT SHOP OPERATIONS</div><h1>{activeSection}</h1></div><div className="connection-status"><span className="status-dot" />Database disconnected</div></header>
        {activeSection === "Overview" || activeSection === "Printers" ? <FleetWorkspace /> : <PlaceholderSection section={activeSection} />}
        <footer className="page-footer"><span>Printer Manager Rust</span><span>Migration build · 0.1.0</span></footer>
      </main>
    </div>
  );
}
