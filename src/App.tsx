import { useState } from "react";

type Section = "Overview" | "Printers" | "Analytics" | "Reports" | "Consumables" | "Settings";
const sections: Section[] = ["Overview", "Printers", "Analytics", "Reports", "Consumables", "Settings"];

export default function App() {
  const [activeSection, setActiveSection] = useState<Section>("Overview");

  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand">
          <div className="brand-mark">P</div>
          <div><div className="brand-title">Printer Manager</div><div className="brand-subtitle">LOCAL FLEET CONTROL</div></div>
        </div>
        <div className="nav-label">WORKSPACE</div>
        <nav aria-label="Main navigation">
          {sections.map((section) => (
            <button className={activeSection === section ? "nav-item active" : "nav-item"} key={section}
              onClick={() => setActiveSection(section)} type="button">
              <span className="nav-indicator" />{section}
            </button>
          ))}
        </nav>
        <div className="sidebar-footer"><span className="status-dot" />Rust engine scaffold</div>
      </aside>
      <main className="main-content">
        <header className="topbar">
          <div><div className="eyebrow">PRINT SHOP OPERATIONS</div><h1>{activeSection}</h1></div>
          <div className="connection-status"><span className="status-dot" />Local application</div>
        </header>
        <section className="welcome-panel">
          <div className="welcome-copy">
            <div className="eyebrow">MIGRATION BUILD · 0.1.0</div>
            <h2>{activeSection === "Overview" ? "A reliable foundation for your printer fleet." : activeSection + " workspace"}</h2>
            <p>The Rust backend and desktop integration are being established. Existing printer monitoring, database records and business logic will be migrated only after their current behavior is documented.</p>
          </div>
          <div className="engine-badge"><span className="engine-pulse" />ENGINE SCAFFOLD</div>
        </section>
        <section className="notice-panel">
          <div className="notice-icon">i</div>
          <div><h3>No live printer data connected yet</h3>
            <p>This is the initial UI scaffold, not a replacement for the existing Python application. No printers are being polled and no production database has been opened or modified.</p>
          </div>
        </section>
        <footer className="page-footer"><span>Printer Manager Rust</span><span>Migration foundation · Windows desktop</span></footer>
      </main>
    </div>
  );
}
