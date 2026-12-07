# Existing SQLite database setup

The Rust application reads the existing Print Shop Manager SQLite files. It does not create a replacement database or run schema migrations.

## Recommended folder

Create this folder in the repository:

`src-tauri/data/`

Copy your existing files into it using these names:

- `src-tauri/data/printshop.db` — primary printer, counters, maintenance and analytics database.
- `src-tauri/data/consumables.db` — separate consumables inventory and history database.

If your primary database is named `printshop_v14.db`, that filename is also detected in the same folder.

The application also checks the current working directory, the executable directory (and its `data` subfolder), and the Tauri application data directory for the same filenames. The first existing candidate is used.

## Important

- Keep the original files backed up before testing.
- Do not put database files in Git. The repository ignores `*.db`, SQLite WAL/SHM files, and related database extensions.
- The current API opens the existing database in SQLite read-write mode so WAL-mode databases can be accessed reliably. Its current API handlers only run SELECT queries: they do not alter the old schema or records. Keep a backup before testing.
- The compatibility API is available on port `5000` while the desktop app is running.
- `GET /health` reports which database paths were detected.
- The existing Python API must be stopped before starting the Rust app if it is already using port `5000`.

## API endpoints

The existing route names are retained:

- `GET /`
- `GET /dashboard`
- `GET /machines`
- `GET /reports`
- `GET /analytics/daily?days=7`
- `GET /analytics/heatmap?days=7`
- `GET /analytics/live`
- `GET /analytics/peak`

The analytics endpoints require the existing `analytics_30min` table. If it is absent from the supplied database, those endpoints return a database error rather than fabricated results.
