//! Fremdschluessel bestehender Tabellen aendern.
//!
//! SQLite kennt kein `ALTER TABLE ... DROP CONSTRAINT`. Die Tabelle wird
//! deshalb neu aufgebaut: neue Tabelle anlegen, Saetze kopieren, alte Tabelle
//! loeschen, neue umbenennen. Vorlage ist die Tabelle in der Datenbank, nicht
//! das Schema. So bleiben auch Spalten erhalten, die das Schema nicht mehr kennt.

use std::collections::{BTreeMap, HashSet};

use data_store::schema::Schema;
use relational_core::ddl::{quote, ForeignKeyChange};
use rusqlite::Connection;
use tracing::{error, info};

/// Setzt die Aenderungen um, je Tabelle ganz oder gar nicht.
pub(crate) fn apply(
    conn: &Connection,
    schema: &Schema,
    changes: &[ForeignKeyChange],
) -> anyhow::Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    // Mit aktiver Pruefung wuerde DROP TABLE die Kaskaden ausloesen und Kinder
    // loeschen. In einer offenen Transaktion bliebe das PRAGMA wirkungslos.
    anyhow::ensure!(
        conn.is_autocommit(),
        "Fremdschluessel lassen sich nicht in einer offenen Transaktion aendern"
    );
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    let result = changes
        .iter()
        .try_for_each(|change| apply_change(conn, schema, change));
    conn.pragma_update(None, "foreign_keys", "ON")?;
    result
}

fn apply_change(
    conn: &Connection,
    schema: &Schema,
    change: &ForeignKeyChange,
) -> anyhow::Result<()> {
    if rebuild(conn, schema, change)? {
        info!(
            "Migration: Fremdschluessel auf {} angeglichen ({} entfallen, {} angelegt)",
            change.table,
            change.drop.len(),
            usize::from(change.add.is_some())
        );
        return Ok(());
    }
    // Der Server soll trotz verwaister Saetze starten. Veraltete
    // Fremdschluessel entfallen auch dann.
    error!(
        "Migration: {} enthaelt Saetze ohne zugehoerigen Elternsatz, \
         der neue Fremdschluessel wird nicht angelegt",
        change.table
    );
    if !change.drop.is_empty() {
        let drop_only = ForeignKeyChange {
            add: None,
            ..change.clone()
        };
        rebuild(conn, schema, &drop_only)?;
    }
    Ok(())
}

/// Baut die Tabelle neu auf. `false`, wenn Saetze den neuen Fremdschluessel
/// verletzen; die Tabelle ist dann unveraendert.
fn rebuild(conn: &Connection, schema: &Schema, change: &ForeignKeyChange) -> anyhow::Result<bool> {
    let table = quote(&change.table);
    let temp = quote(&format!("{}__neu", change.table));
    let columns = read_columns(conn, &change.table)?;
    let set = schema.set(&change.table)?;

    let mut parts: Vec<String> = columns
        .iter()
        .map(|c| {
            // Eine fruehere Komposition kann Pflicht gewesen sein, die
            // Assoziation ist es nicht mehr.
            let nullable = set.get_column(&c.name).is_ok_and(|s| s.nullable);
            let mut ddl = format!("{} {}", quote(&c.name), c.data_type);
            if c.not_null && !nullable {
                ddl.push_str(" NOT NULL");
            }
            if let Some(default) = &c.default {
                ddl.push_str(&format!(" DEFAULT ({default})"));
            }
            ddl
        })
        .collect();
    let mut keys: Vec<&TableColumn> = columns.iter().filter(|c| c.key_position > 0).collect();
    keys.sort_by_key(|c| c.key_position);
    if !keys.is_empty() {
        parts.push(format!(
            "PRIMARY KEY ({})",
            quoted(keys.iter().map(|c| &c.name))
        ));
    }
    let dropped: HashSet<&str> = change.drop.iter().map(|fk| fk.name.as_str()).collect();
    for (id, clause) in read_foreign_key_clauses(conn, &change.table)? {
        if !dropped.contains(id.to_string().as_str()) {
            parts.push(clause);
        }
    }
    if let Some(fk) = &change.add {
        parts.push(fk.clause.clone());
    }

    // DROP TABLE nimmt Indizes und Trigger mit.
    let dependents: Vec<String> = conn
        .prepare(
            "SELECT sql FROM sqlite_master \
             WHERE tbl_name = ?1 AND type IN ('index', 'trigger') AND sql IS NOT NULL",
        )?
        .query_map([&change.table], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;

    let names = quoted(columns.iter().map(|c| &c.name));
    // Ohne Commit rollt die Transaktion beim Verlassen zurueck.
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(&format!(
        "CREATE TABLE {temp} ({});\n\
         INSERT INTO {temp} ({names}) SELECT {names} FROM {table};\n\
         DROP TABLE {table};\n\
         ALTER TABLE {temp} RENAME TO {table};",
        parts.join(", ")
    ))?;
    for sql in &dependents {
        tx.execute_batch(sql)?;
    }
    if change.add.is_some() {
        let violated = tx
            .prepare(&format!("PRAGMA foreign_key_check({table})"))?
            .exists([])?;
        if violated {
            return Ok(false);
        }
    }
    tx.commit()?;
    Ok(true)
}

struct TableColumn {
    name: String,
    data_type: String,
    not_null: bool,
    default: Option<String>,
    /// Stelle im Primaerschluessel ab 1, sonst 0.
    key_position: i64,
}

fn read_columns(conn: &Connection, table: &str) -> rusqlite::Result<Vec<TableColumn>> {
    conn.prepare(&format!("PRAGMA table_info({})", quote(table)))?
        .query_map([], |row| {
            Ok(TableColumn {
                name: row.get("name")?,
                data_type: row.get("type")?,
                not_null: row.get("notnull")?,
                default: row.get("dflt_value")?,
                key_position: row.get("pk")?,
            })
        })?
        .collect()
}

/// Bestehende Fremdschluessel als DDL, nach ihrer Nummer im Katalog.
fn read_foreign_key_clauses(
    conn: &Connection,
    table: &str,
) -> rusqlite::Result<BTreeMap<i64, String>> {
    #[derive(Default)]
    struct ForeignKey {
        target: String,
        actions: String,
        from: Vec<String>,
        /// Leer, wenn der Fremdschluessel den Primaerschluessel des Ziels meint.
        to: Vec<String>,
    }
    let mut keys: BTreeMap<i64, ForeignKey> = BTreeMap::new();
    let mut stmt = conn.prepare(&format!("PRAGMA foreign_key_list({})", quote(table)))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let key = keys.entry(row.get("id")?).or_default();
        key.target = row.get("table")?;
        key.actions = format!(
            "ON UPDATE {} ON DELETE {}",
            row.get::<_, String>("on_update")?,
            row.get::<_, String>("on_delete")?
        );
        key.from.push(row.get("from")?);
        key.to.extend(row.get::<_, Option<String>>("to")?);
    }
    Ok(keys
        .into_iter()
        .map(|(id, key)| {
            let to = if key.to.is_empty() {
                String::new()
            } else {
                format!(" ({})", quoted(&key.to))
            };
            let clause = format!(
                "FOREIGN KEY ({}) REFERENCES {}{to} {}",
                quoted(&key.from),
                quote(&key.target),
                key.actions
            );
            (id, clause)
        })
        .collect())
}

fn quoted<'a>(names: impl IntoIterator<Item = &'a String>) -> String {
    names
        .into_iter()
        .map(|name| quote(name))
        .collect::<Vec<_>>()
        .join(", ")
}
