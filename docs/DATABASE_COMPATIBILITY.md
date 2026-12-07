# Database compatibility contract (Python v14)

## Goal

The Rust application must read and write the existing Python application's SQLite databases without changing their schema or losing records. This is a compatibility port, not a database redesign.

The Rust inspection command is deliberately read-only. It opens a caller-supplied path with SQLite read-only flags and reports the database integrity result, SQLite schema objects, table columns, defaults, primary-key positions, and hidden/generated-column metadata. It does not create files, run migrations, set journal mode, or write data.

Tauri command: `inspect_sqlite_database({ path: string })`

Call it separately for the primary database and the consumables database. The command does not guess database paths.

## Schema explicitly declared in the current Python source

### Primary database

Source: legacy `core/db.py`

```sql
CREATE TABLE machines (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    ip TEXT NOT NULL,
    brand TEXT,
    model TEXT,
    is_color INTEGER DEFAULT 1,
    active INTEGER DEFAULT 1
);

CREATE TABLE machine_counters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    machine_id INTEGER NOT NULL,
    timestamp DATETIME DEFAULT (datetime('now','localtime')),
    total_impressions INTEGER
);

CREATE TABLE maintenance_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    machine_id INTEGER,
    timestamp DATETIME DEFAULT (datetime('now','localtime')),
    type TEXT,
    note TEXT,
    counter INTEGER
);
```

Indexes declared by Python:

- `idx_m_active` on `machines(active)`
- `idx_c_mid` on `machine_counters(machine_id)`
- `idx_mlog_mid_time` on `maintenance_logs(machine_id, timestamp)`
- `idx_c_timestamp` on `machine_counters(timestamp)`

### Primary database: analytics tables

Source: legacy `core/analytics_recorder.py`. These are created lazily by `init_tables()`.

```sql
CREATE TABLE analytics_30min (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    machine_id INTEGER NOT NULL,
    ts TEXT NOT NULL,
    clicks INTEGER NOT NULL,
    UNIQUE(machine_id, ts)
);

CREATE TABLE analytics_baseline (
    machine_id INTEGER PRIMARY KEY,
    last_total INTEGER NOT NULL,
    last_ts TEXT NOT NULL
);
```

### Optional legacy machine columns

Legacy `core/models.py` attempts to read/write `machines.serial` and `machines.last_online`, but explicitly catches errors when those columns do not exist. A separate legacy script `add_daily_table.py` adds `serial TEXT` to `machines`.

Therefore, the Python code supports more than one historical schema version. Rust must inspect the actual file and must not assume these optional columns exist.

### Separate consumables database

Source: legacy `core/consumables_db.py`

```sql
CREATE TABLE consumables (
    machine_id INTEGER,
    code TEXT,
    name TEXT,
    category TEXT,
    last_counter INTEGER DEFAULT 0,
    note TEXT,
    PRIMARY KEY (machine_id, code)
);

CREATE TABLE consumable_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    machine_id INTEGER,
    code TEXT,
    name TEXT,
    old_counter INTEGER,
    new_counter INTEGER,
    yield_used INTEGER,
    note TEXT,
    ts TEXT
);
```

## Important compatibility observations

- The primary database path is selected by Python in `core/db.py`: it prefers a sibling `printshop.db` when present, otherwise `printshop_v14.db`.
- The consumables module currently uses the relative path `consumables.db`. Confirm the actual working directory used by the deployed Python app before implementing automatic path resolution.
- Python enables SQLite WAL mode on its primary connection pool. The Rust inspector does not change journal mode.
- Python uses local-time timestamp strings in several write paths. Preserve those formats and the existing daily-report calculations when porting behavior.
- Analytics writes use a 30-minute slot key formatted as `%Y-%m-%d %H:%M:%S`, but the recorder polls every 60 seconds.
- Do not create missing optional columns or tables as a side effect of opening a database.

## What is not yet verified

The source declarations are not proof of the exact schema in the user's live database. The repository's tracked `.db` files are Git LFS pointer-sized placeholders, not usable SQLite databases. Historical databases may contain additional tables, columns, indexes, or schema repairs.

Before implementing production reads/writes, run the read-only inspector against a safe copy of the actual primary database and the actual consumables database. Compare the full schema report and run a Python-versus-Rust behavior test on copies. Do not upload a live database containing customer or business data to a public repository.
