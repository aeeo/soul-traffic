//! 本机历史：按「小时 × 应用」汇总的字节数。小时桶按 UTC 整点对齐。
//! schema 与 macOS `Store.swift` 相同：`usage(hour, app, name, down, up)` 与 `machine(hour, down, up)`。

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};

use crate::config::data_home;
use crate::usage::{HourRow, UsageOrder, UsageRow};

#[derive(Debug)]
pub enum StoreError {
    Open(String),
    Sql(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Open(m) => write!(f, "无法打开数据库：{m}"),
            StoreError::Sql(m) => write!(f, "数据库错误：{m}"),
        }
    }
}

impl std::error::Error for StoreError {}

pub struct Store {
    path: String,
    conn: Mutex<Connection>,
}

impl Store {
    pub fn default_path() -> PathBuf {
        data_home().join("data.sqlite")
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn open_default() -> Result<Self, StoreError> {
        Self::open(Self::default_path())
    }

    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, StoreError> {
        let path = path.as_ref().to_path_buf();
        if path != Path::new(":memory:") {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| StoreError::Open(e.to_string()))?;
            }
        }
        let conn = if path == Path::new(":memory:") {
            Connection::open_in_memory().map_err(|e| StoreError::Open(e.to_string()))?
        } else {
            Connection::open(&path).map_err(|e| StoreError::Open(e.to_string()))?
        };
        conn.busy_timeout(Duration::from_millis(3000))
            .map_err(|e| StoreError::Open(e.to_string()))?;
        let store = Store {
            path: path.to_string_lossy().into_owned(),
            conn: Mutex::new(conn),
        };
        store.exec("PRAGMA journal_mode=WAL")?;
        store.exec("PRAGMA synchronous=NORMAL")?;
        store.exec(
            "CREATE TABLE IF NOT EXISTS usage(
               hour INTEGER NOT NULL,
               app  TEXT    NOT NULL,
               name TEXT    NOT NULL,
               down INTEGER NOT NULL DEFAULT 0,
               up   INTEGER NOT NULL DEFAULT 0,
               PRIMARY KEY(hour, app)
             )",
        )?;
        store.exec(
            "CREATE TABLE IF NOT EXISTS machine(
               hour INTEGER PRIMARY KEY,
               down INTEGER NOT NULL DEFAULT 0,
               up   INTEGER NOT NULL DEFAULT 0
             )",
        )?;
        Ok(store)
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn exec(&self, sql: &str) -> Result<(), StoreError> {
        self.conn()
            .execute_batch(sql)
            .map_err(|e| StoreError::Sql(e.to_string()))
    }

    // MARK: 写

    pub fn add(
        &self,
        hour: i64,
        apps: &[(String, String, u64, u64)],
        machine_down: u64,
        machine_up: u64,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn();
        let tx = conn
            .transaction()
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO usage(hour, app, name, down, up) VALUES(?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(hour, app) DO UPDATE SET
                       down = down + excluded.down, up = up + excluded.up, name = excluded.name",
                )
                .map_err(|e| StoreError::Sql(e.to_string()))?;
            for (id, name, down, up) in apps {
                stmt.execute(params![
                    hour,
                    id,
                    name,
                    clamp_i64(*down),
                    clamp_i64(*up)
                ])
                .map_err(|e| StoreError::Sql(e.to_string()))?;
            }
            if machine_down > 0 || machine_up > 0 {
                tx.execute(
                    "INSERT INTO machine(hour, down, up) VALUES(?1, ?2, ?3)
                     ON CONFLICT(hour) DO UPDATE SET down = down + excluded.down, up = up + excluded.up",
                    params![hour, clamp_i64(machine_down), clamp_i64(machine_up)],
                )
                .map_err(|e| StoreError::Sql(e.to_string()))?;
            }
        }
        tx.commit().map_err(|e| StoreError::Sql(e.to_string()))
    }

    pub fn purge(&self, before_hour: i64) -> Result<(), StoreError> {
        let conn = self.conn();
        conn.execute("DELETE FROM usage WHERE hour < ?1", params![before_hour])
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        conn.execute("DELETE FROM machine WHERE hour < ?1", params![before_hour])
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        Ok(())
    }

    // MARK: 读

    /// 区间 `[from, to)` 内的前 N 名应用，`order` 决定按总量、下载还是上传降序；同值按名称。
    pub fn top_apps(
        &self,
        from: i64,
        to: i64,
        limit: usize,
        order: UsageOrder,
    ) -> Result<Vec<UsageRow>, StoreError> {
        let n = limit.clamp(1, 1000) as i64;
        let sql = format!(
            "SELECT app, MAX(name), SUM(down), SUM(up) FROM usage
             WHERE hour >= ?1 AND hour < ?2
             GROUP BY app ORDER BY {} DESC, MAX(name) ASC LIMIT ?3",
            order.sql()
        );
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql).map_err(|e| StoreError::Sql(e.to_string()))?;
        let rows = stmt
            .query_map(params![from, to, n], |row| {
                Ok(UsageRow {
                    id: row.get::<_, String>(0)?,
                    name: row.get::<_, String>(1)?,
                    down: as_u64(row.get::<_, i64>(2)?),
                    up: as_u64(row.get::<_, i64>(3)?),
                })
            })
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| StoreError::Sql(e.to_string()))
    }

    pub fn machine_total(&self, from: i64, to: i64) -> Result<(u64, u64), StoreError> {
        let conn = self.conn();
        let value = conn
            .query_row(
                "SELECT COALESCE(SUM(down), 0), COALESCE(SUM(up), 0) FROM machine WHERE hour >= ?1 AND hour < ?2",
                params![from, to],
                |row| Ok((as_u64(row.get::<_, i64>(0)?), as_u64(row.get::<_, i64>(1)?))),
            )
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        Ok(value)
    }

    pub fn hours(&self, from: i64, to: i64) -> Result<Vec<HourRow>, StoreError> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT hour, down, up FROM machine WHERE hour >= ?1 AND hour < ?2 ORDER BY hour")
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        let rows = stmt
            .query_map(params![from, to], |row| {
                Ok(HourRow {
                    hour: row.get::<_, i64>(0)?,
                    down: as_u64(row.get::<_, i64>(1)?),
                    up: as_u64(row.get::<_, i64>(2)?),
                })
            })
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| StoreError::Sql(e.to_string()))
    }

    /// 已记录的小时数与最早的小时；没有记录时 `(0, None)`。
    pub fn coverage(&self) -> Result<(usize, Option<i64>), StoreError> {
        let conn = self.conn();
        let value = conn
            .query_row("SELECT COUNT(*), MIN(hour) FROM machine", [], |row| {
                let count: i64 = row.get(0)?;
                let first: Option<i64> = row.get(1)?;
                Ok((count as usize, first))
            })
            .or_else(|e| Err(StoreError::Sql(e.to_string())))?;
        Ok(value)
    }

    /// 只读查询一个值是否存在（自检用）。
    pub fn has_usage(&self) -> Result<bool, StoreError> {
        let conn = self.conn();
        let found: Option<i64> = conn
            .query_row("SELECT 1 FROM usage LIMIT 1", [], |row| row.get(0))
            .optional()
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        Ok(found.is_some())
    }
}

fn clamp_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn as_u64(value: i64) -> u64 {
    value.max(0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_db() -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "soul-traffic-store-test-{}-{}",
            std::process::id(),
            n
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("data.sqlite")
    }

    fn app(id: &str, name: &str, down: u64, up: u64) -> (String, String, u64, u64) {
        (id.into(), name.into(), down, up)
    }

    #[test]
    fn upsert_sums_and_orders() {
        let path = temp_db();
        let store = Store::open(&path).unwrap();
        let h = 3600;
        store
            .add(h, &[app("a", "A", 100, 10), app("b", "B", 5, 50)], 105, 60)
            .unwrap();
        store.add(h, &[app("a", "A", 50, 5)], 50, 5).unwrap();
        let total = store.top_apps(h, h + 3600, 5, UsageOrder::Total).unwrap();
        assert_eq!(total[0].id, "a");
        assert_eq!((total[0].down, total[0].up), (150, 15));
        assert_eq!(total[1].id, "b");
        assert_eq!((total[1].down, total[1].up), (5, 50));

        let by_down = store.top_apps(h, h + 3600, 5, UsageOrder::Down).unwrap();
        assert_eq!(by_down[0].id, "a");
        let by_up = store.top_apps(h, h + 3600, 5, UsageOrder::Up).unwrap();
        assert_eq!(by_up[0].id, "b");

        assert_eq!(store.machine_total(h, h + 3600).unwrap(), (155, 65));
        assert_eq!(store.hours(h, h + 3600).unwrap()[0].down, 155);
        assert_eq!(store.coverage().unwrap(), (1, Some(h)));
    }

    #[test]
    fn purge_removes_old_buckets() {
        let path = temp_db();
        let store = Store::open(&path).unwrap();
        let h = 7200;
        store.add(h, &[app("a", "A", 1, 2)], 1, 2).unwrap();
        store.purge(h + 3600).unwrap();
        assert!(store.top_apps(h, h + 3600, 5, UsageOrder::Total).unwrap().is_empty());
        assert_eq!(store.machine_total(h, h + 3600).unwrap(), (0, 0));
        assert!(!store.has_usage().unwrap());
        assert_eq!(store.coverage().unwrap(), (0, None));
    }

    #[test]
    fn limit_is_clamped_and_ties_sort_by_name() {
        let path = temp_db();
        let store = Store::open(&path).unwrap();
        store
            .add(
                0,
                &[app("z", "Z", 10, 0), app("a", "A", 5, 5)],
                15,
                5,
            )
            .unwrap();
        let rows = store.top_apps(0, 3600, 0, UsageOrder::Total).unwrap();
        assert_eq!(rows.len(), 1);
        let rows = store.top_apps(0, 3600, 10, UsageOrder::Total).unwrap();
        assert_eq!(rows[0].name, "A");
        assert_eq!(rows[1].name, "Z");
    }

    #[test]
    fn persists_across_reopen() {
        let path = temp_db();
        {
            let store = Store::open(&path).unwrap();
            store.add(0, &[app("a", "A", 1, 1)], 1, 1).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.machine_total(0, 3600).unwrap(), (1, 1));
    }
}
