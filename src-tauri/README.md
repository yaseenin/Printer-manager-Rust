# Rust backend

Rust will own printer polling, database access, analytics, API serving and application lifecycle.

Planned modules:
- database: inspect and preserve the legacy SQLite schema before writes
- monitoring: asynchronous polling lifecycle, SNMP, ping, timeouts and retry policy
- analytics: port existing calculations without changing their meaning
- api: preserve existing Flask routes and JSON contracts
- backup: consistent SQLite backup and integrity verification

Do not add guessed printer OIDs, counter formulas, legacy table definitions or API response shapes. Retrieve them from the original application first.
