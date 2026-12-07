# Printer Manager Rust

Reliability-focused migration of the existing Print Shop Manager v14.

## Target architecture
- Desktop: Tauri 2
- UI: React + TypeScript + Vite
- Core: Rust
- Storage: SQLite, preserving the existing schema and historical records
- Async runtime: Tokio
- Local HTTP API: Axum, after documenting the current Flask contract

## Migration rules
1. Preserve every existing feature and workflow unless a change is approved.
2. Do not guess the legacy SQLite schema, SNMP OIDs, counter formulas, API payloads or printer-specific behavior.
3. Audit the original Python source and database before compatibility-sensitive implementation.
4. Keep the existing application and production database untouched during development.
5. Compare old and new behavior side-by-side before cutover.
6. Never commit live databases, credentials, printer addresses or operational logs.

## Planned modules
- database: schema inspection, SQLite access, migrations, backups and integrity checks
- monitoring: SNMP, ping, timeouts, retries and worker lifecycle
- analytics: existing reports and calculations
- api: backward-compatible local HTTP API
- desktop: Tauri commands and application lifecycle
- frontend: dashboard, printers, analytics, reports, consumables and settings

## Current status
Stage 0: repository bootstrap. No legacy business logic has been replaced yet. The next step is to inspect the original Python repository and document its schema, endpoints, workers and printer logic before porting them.

## Prerequisites
- Rust stable
- Node.js LTS and npm
- Windows build tools required by Tauri 2
- WebView2 Runtime

## Run locally
~~~powershell
npm install
npm run tauri dev
~~~

Windows prerequisites: https://v2.tauri.app/start/prerequisites/
