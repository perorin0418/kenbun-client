//! 1 つのファイルに、表ごとに JSON の値を保存する。1 件ごとに確実に書き終えてから戻る。
//!
//! 更新に失敗して前のバージョンに戻っても読めるように、保存する型を変えるときは、
//! 省略できる項目の追加だけにする。

use std::path::Path;

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition, TableError};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::log;

pub struct JsonStore(Database);

impl JsonStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(text)?;
        }
        Database::create(path).map(Self).map_err(text)
    }

    pub fn put<T: Serialize>(&self, table: &str, key: &str, value: &T) -> Result<(), String> {
        let bytes = serde_json::to_vec(value).map_err(text)?;
        let write = self.0.begin_write().map_err(text)?;
        write.open_table(definition(table)).map_err(text)?.insert(key, bytes.as_slice()).map_err(text)?;
        write.commit().map_err(text)
    }

    pub fn delete(&self, table: &str, key: &str) -> Result<(), String> {
        let write = self.0.begin_write().map_err(text)?;
        write.open_table(definition(table)).map_err(text)?.remove(key).map_err(text)?;
        write.commit().map_err(text)
    }

    pub fn clear(&self, table: &str) -> Result<(), String> {
        let write = self.0.begin_write().map_err(text)?;
        write.delete_table(definition(table)).map_err(text)?;
        write.commit().map_err(text)
    }

    pub fn get<T: DeserializeOwned>(&self, table: &str, key: &str) -> Option<T> {
        self.read(table, Some(key)).pop()
    }

    /// 値が無いことと、読めないことを分ける
    pub fn try_get<T: DeserializeOwned>(&self, table: &str, key: &str) -> Result<Option<T>, String> {
        let found = self.read_bytes(table, Some(key))?;
        found.first().map(|bytes| serde_json::from_slice(bytes).map_err(text)).transpose()
    }

    pub fn all<T: DeserializeOwned>(&self, table: &str) -> Vec<T> {
        self.read(table, None)
    }

    /// 読めない値は、消さずに残してログに書く
    fn read<T: DeserializeOwned>(&self, table: &str, only: Option<&str>) -> Vec<T> {
        let found = self.read_bytes(table, only).unwrap_or_else(|e| {
            log::write(&format!("保存した内容を読めませんでした（{table}）。{e}"));
            Vec::new()
        });
        let parse = |bytes: Vec<u8>| match serde_json::from_slice(&bytes) {
            Ok(value) => Some(value),
            Err(e) => {
                log::write(&format!("保存した内容の形が違います（{table}）。{e}"));
                None
            }
        };
        found.into_iter().filter_map(parse).collect()
    }

    fn read_bytes(&self, table: &str, only: Option<&str>) -> Result<Vec<Vec<u8>>, String> {
        let read = self.0.begin_read().map_err(text)?;
        let table = match read.open_table(definition(table)) {
            Ok(table) => table,
            Err(TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(e) => return Err(text(e)),
        };
        if let Some(key) = only {
            let value = table.get(key).map_err(text)?;
            return Ok(value.map(|v| v.value().to_vec()).into_iter().collect());
        }
        table.iter().map_err(text)?.map(|row| Ok(row.map_err(text)?.1.value().to_vec())).collect()
    }
}

fn definition(table: &str) -> TableDefinition<'_, &'static str, &'static [u8]> {
    TableDefinition::new(table)
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}
