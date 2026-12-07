use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct DatabaseInspection {
    pub path: String,
    pub integrity_check: String,
    pub user_version: i64,
    pub application_id: i64,
    pub objects: Vec<SchemaObject>,
    pub tables: Vec<TableInfo>,
}

#[derive(Debug, Serialize)]
pub struct SchemaObject {
    pub object_type: String,
    pub name: String,
    pub table_name: String,
    pub sql: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TableInfo {
    pub name: String,
    pub columns: Vec<ColumnInfo>,
}

#[derive(Debug, Serialize)]
pub struct ColumnInfo {
    pub cid: i64,
    pub name: String,
    pub data_type: String,
    pub not_null: bool,
    pub default_value: Option<String>,
    pub primary_key_position: i64,
    pub hidden: i64,
}

/// Opens an existing SQLite database strictly read-only.
/// This function does not create a database, run migrations, or change PRAGMAs.
pub fn inspect_database(path: &str) -> Result<DatabaseInspection, String> {
    if !Path::new(path).is_file() {
        return Err(format!("Database file does not exist: {}", path));
    }

    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("Could not open database read-only: {}", error))?;

    let integrity_check: String = connection
        .pragma_query_value(None, "integrity_check", |row| row.get(0))
        .map_err(|error| format!("SQLite integrity check failed to run: {}", error))?;

    let user_version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|error| format!("Could not read user_version: {}", error))?;

    let application_id: i64 = connection
        .pragma_query_value(None, "application_id", |row| row.get(0))
        .map_err(|error| format!("Could not read application_id: {}", error))?;

    let mut object_statement = connection
        .prepare(
            "SELECT type, name, tbl_name, sql
             FROM sqlite_master
             WHERE name NOT LIKE 'sqlite_%'
             ORDER BY type, name",
        )
        .map_err(|error| format!("Could not read SQLite schema objects: {}", error))?;

    let objects = object_statement
        .query_map([], |row| {
            Ok(SchemaObject {
                object_type: row.get(0)?,
                name: row.get(1)?,
                table_name: row.get(2)?,
                sql: row.get(3)?,
            })
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    let table_names = objects
        .iter()
        .filter(|object| object.object_type == "table")
        .map(|object| object.name.clone())
        .collect::<Vec<_>>();

    let mut tables = Vec::with_capacity(table_names.len());
    for table_name in table_names {
        let mut statement = connection
            .prepare(&format!("PRAGMA table_xinfo({})", quote_sqlite_string(&table_name)))
            .map_err(|error| format!("Could not inspect table {}: {}", table_name, error))?;

        let columns = statement
            .query_map([], |row| {
                Ok(ColumnInfo {
                    cid: row.get(0)?,
                    name: row.get(1)?,
                    data_type: row.get(2)?,
                    not_null: row.get::<_, i64>(3)? != 0,
                    default_value: row.get(4)?,
                    primary_key_position: row.get(5)?,
                    hidden: row.get(6)?,
                })
            })
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;

        tables.push(TableInfo {
            name: table_name,
            columns,
        });
    }

    Ok(DatabaseInspection {
        path: path.to_string(),
        integrity_check,
        user_version,
        application_id,
        objects,
        tables,
    })
}

fn quote_sqlite_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
