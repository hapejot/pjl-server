//! Systemkatalog von SQLite.
//!
//! Der Katalog haelt die Verbindung ueber ihren Mutex, nicht als nackte
//! Referenz. `rusqlite::Connection` ist zwar `Send`, aber nicht `Sync` - eine
//! `&Connection` koennte die Migration nicht ueber einen `await`-Punkt
//! hinweg festhalten. Gesperrt wird innerhalb der Methode und dort auch
//! wieder freigegeben; zwischen Sperre und Rueckgabe liegt kein `await`.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

use data_store::StoreError;
use relational_core::catalog::ExistingForeignKey;
use relational_core::ddl::quote;
use relational_core::Catalog;
use rusqlite::Connection;

pub struct SqliteCatalog<'a> {
    conn: &'a Mutex<Connection>,
}

impl<'a> SqliteCatalog<'a> {
    pub fn new(conn: &'a Mutex<Connection>) -> Self {
        Self { conn }
    }
}

fn catalog_err(e: impl std::fmt::Display) -> StoreError {
    StoreError::Conversion(format!("Katalog: {e}"))
}

#[async_trait::async_trait]
impl Catalog for SqliteCatalog<'_> {
    async fn table_exists(&self, table: &str) -> Result<bool, StoreError> {
        let conn = self.conn.lock().expect("connection lock");
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |row| row.get(0),
            )
            .map_err(catalog_err)?;
        Ok(count > 0)
    }

    async fn existing_columns(&self, table: &str) -> Result<HashSet<String>, StoreError> {
        // PRAGMA nimmt den Tabellennamen nicht als Parameter entgegen. Der
        // Name stammt aus dem Schema, nicht aus einer Anfrage, und wird
        // zusaetzlich gequotet.
        let conn = self.conn.lock().expect("connection lock");
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({})", quote(table)))
            .map_err(catalog_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(catalog_err)?;
        let mut columns = HashSet::new();
        for row in rows {
            columns.insert(row.map_err(catalog_err)?);
        }
        Ok(columns)
    }

    /// SQLite kennt keine verlaesslichen Constraint-Namen. Als Name dient die
    /// laufende Nummer aus `PRAGMA foreign_key_list`.
    async fn foreign_keys(&self, table: &str) -> Result<Vec<ExistingForeignKey>, StoreError> {
        let conn = self.conn.lock().expect("connection lock");
        let mut stmt = conn
            .prepare(&format!("PRAGMA foreign_key_list({})", quote(table)))
            .map_err(catalog_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>("id")?,
                    row.get::<_, String>("table")?,
                    row.get::<_, String>("from")?,
                ))
            })
            .map_err(catalog_err)?;
        let mut keys: BTreeMap<i64, ExistingForeignKey> = BTreeMap::new();
        for row in rows {
            let (id, target_table, column) = row.map_err(catalog_err)?;
            keys.entry(id)
                .or_insert_with(|| ExistingForeignKey {
                    name: id.to_string(),
                    columns: vec![],
                    target_table,
                })
                .columns
                .push(column);
        }
        Ok(keys
            .into_values()
            .map(|mut key| {
                key.columns.sort();
                key
            })
            .collect())
    }
}

#[cfg(test)]
mod tests;
