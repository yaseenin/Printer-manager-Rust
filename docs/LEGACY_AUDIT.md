# Legacy application audit — initial pass

Source repository: https://github.com/yaseenin/printshop_manager_v14
Audited branch: main
Audit scope: repository tree, application entry point, configuration, database, SNMP, ping, workers, analytics, UI modules and Flask API.

This is a source-code inventory, not a complete behavioral verification. Runtime behavior and the live SQLite schema still need to be checked against a safe copy of the production database.

## 1. Current application stack

- Python desktop application using Tkinter / ttk.
- Pillow for splash and image assets.
- Pystray for the system tray.
- Flask for the local HTTP API.
- SQLite with a custom Python connection pool.
- PySNMP for printer SNMP queries.
- Socket connection to TCP port 9100 followed by ICMP ping fallback for reachability.
- Python threads managed by a custom BackgroundWorker / THREAD_MANAGER.
- Matplotlib, NumPy and OpenPyXL are present in requirements for analytics and reports.

## 2. Main modules found

- main.pyw: application lifecycle, startup/shutdown, system tray and background worker orchestration.
- config.py: database paths, SNMP settings, OID candidates, ping timeout, worker intervals, API host/port and refresh settings.
- api_server.py: Flask API.
- core/db.py: SQLite connection pool and primary database initialization.
- core/models.py: machine CRUD, counter access and daily data operations.
- core/snmp.py: SNMP reads, counter candidates and serial-number lookup.
- core/ping.py: TCP/9100 reachability test with ICMP fallback.
- core/thread_manager.py: managed background threads, stop events and worker health state.
- core/analytics_recorder.py: 30-minute analytics recording and baseline logic.
- core/consumables_db.py: separate consumables database and master consumables list.
- core/analytics_live.py, core/analytics_insights.py, core/analytics_patterns.py: analytics support.
- ui/dashboard.py, ui/machines.py, ui/analytics.py, ui/reports.py, ui/maintenance.py, ui/settings.py and other UI modules.

## 3. Flask API routes to preserve

The current API source defines these routes:

- GET /
- GET /dashboard
- GET /machines
- GET /reports
- GET /analytics/daily
- GET /analytics/heatmap
- GET /analytics/live
- GET /analytics/peak

The migration must preserve the route paths, HTTP methods, query parameters, response keys, data types, date/time semantics and error behavior unless an explicit API version change is approved. The full response contracts still need to be extracted and recorded before Axum implementation.

Configuration currently sets API_HOST to 0.0.0.0 and API_PORT to 5000. LAN access is therefore part of the existing behavior and must not be silently removed.

## 4. Monitoring behavior discovered

- SNMP community defaults to public.
- SNMP timeout is configured as 1 second with 1 retry.
- SNMP port is 161.
- Page-counter candidates and serial-number candidates are configured in config.py.
- SNMP engine instances are stored in thread-local storage.
- Reachability first attempts a TCP connection to port 9100, then falls back to the system ping command.
- The analytics recorder has a 60-second polling loop and records 30-minute slots.
- Configuration also defines a 5-minute analytics poll interval; the relationship between these settings must be reconciled with the actual worker startup path before porting.

Do not replace the existing OID candidates or counter-selection behavior with generic assumptions. Port the exact query sequence, response parsing, vendor fallbacks and failure handling from core/snmp.py.

## 5. Database facts discovered from source

- The primary database path prefers a sibling printshop.db when present; otherwise it uses printshop_v14.db in the application directory.
- The primary database connection pool is configured for 10 connections.
- WAL journal mode is enabled on pooled primary database connections.
- core/db.py creates at least machines, machine_counters and maintenance_logs.
- The consumables subsystem uses a separate consumables.db file.
- core/models.py includes compatibility behavior for a machines.serial column that may not exist in older databases.

This is not yet a complete schema inventory. Before implementing Rust writes, inspect every CREATE TABLE, ALTER TABLE, index, trigger and query in the legacy source, then inspect a copy of the actual databases. Preserve the two-database arrangement unless the user approves a schema consolidation.

## 6. Initial migration risks / questions

1. API dashboard code performs per-machine reachability checks and daily-row retrieval. Query count and response latency should be measured before deciding whether to optimize; output behavior must remain the same.
2. There are multiple analytics intervals in configuration and recorder code. Confirm the actual scheduling behavior instead of assuming one interval.
3. The midnight snapshot worker and analytics recorder must not duplicate, skip or shift historical records during migration.
4. The existing database files and WAL/SHM files appear in the legacy repository tree. Do not copy those operational files into this new repository. Use a verified local backup for migration tests.
5. Confirm exact startup/shutdown ordering and every registered worker from main.pyw before implementing the Rust lifecycle.
6. Extract all UI commands and settings behavior from the remaining UI modules before declaring feature parity.

## 7. Next implementation gates

- Complete table / column / index / relationship inventory from all legacy SQL.
- Capture exact Flask JSON contracts for all eight routes.
- Map every background worker, interval, retry policy and shutdown behavior.
- Map SNMP query flow and vendor-specific parsing.
- Inspect safe copies of both SQLite databases and record schema fingerprints.
- Only then implement read-only Rust database inspection and compatibility tests.
- Add write operations and live monitoring after read-only parity is demonstrated.
