//! 历史与「今日」合并的纯逻辑，与 macOS `Usage.swift` 同构。

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRow {
    pub id: String,
    pub name: String,
    pub down: u64,
    pub up: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HourRow {
    pub hour: i64,
    pub down: u64,
    pub up: u64,
}

/// 按哪一列取前 N 名。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageOrder {
    Total,
    Down,
    Up,
}

impl UsageOrder {
    /// 只来自这个固定枚举，不拼接任何外部输入。
    pub fn sql(self) -> &'static str {
        match self {
            UsageOrder::Total => "SUM(down) + SUM(up)",
            UsageOrder::Down => "SUM(down)",
            UsageOrder::Up => "SUM(up)",
        }
    }
}

/// 一次落库的批次：某个整点桶里累计的应用与整机增量。写库失败时整批保留，下次重试。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageBatch {
    pub hour: i64,
    pub apps: Vec<UsageRow>,
    pub machine_down: u64,
    pub machine_up: u64,
}

impl UsageBatch {
    pub fn is_empty(&self) -> bool {
        self.apps.is_empty() && self.machine_down == 0 && self.machine_up == 0
    }
}

/// 「今日」= 数据库里的历史 + 采集器内存里还没写库的增量。纯函数，便于单测。
#[derive(Debug, Clone, PartialEq)]
pub struct TodayMerged {
    pub apps: Vec<UsageRow>,
    pub machine_down: u64,
    pub machine_up: u64,
    /// 小时桶起点（秒）→ 下载加上传的字节数。
    pub hours: BTreeMap<i64, f64>,
}

pub fn merge_today(
    db_apps: Vec<UsageRow>,
    db_machine: (u64, u64),
    db_hours: Vec<HourRow>,
    pending: &[UsageBatch],
    from: i64,
    to: i64,
) -> TodayMerged {
    let mut apps: BTreeMap<String, UsageRow> = BTreeMap::new();
    for row in db_apps {
        apps.insert(row.id.clone(), row);
    }
    let mut down = db_machine.0;
    let mut up = db_machine.1;
    let mut hours: BTreeMap<i64, f64> = BTreeMap::new();
    for h in db_hours {
        *hours.entry(h.hour).or_insert(0.0) += (h.down as f64) + (h.up as f64);
    }
    for batch in pending {
        if batch.hour < from || batch.hour >= to {
            continue;
        }
        for row in &batch.apps {
            apps.entry(row.id.clone())
                .and_modify(|cur| {
                    cur.down = cur.down.saturating_add(row.down);
                    cur.up = cur.up.saturating_add(row.up);
                    cur.name = row.name.clone();
                })
                .or_insert_with(|| row.clone());
        }
        down = down.saturating_add(batch.machine_down);
        up = up.saturating_add(batch.machine_up);
        *hours.entry(batch.hour).or_insert(0.0) +=
            (batch.machine_down as f64) + (batch.machine_up as f64);
    }
    let mut sorted: Vec<UsageRow> = apps.into_values().collect();
    sorted.sort_by(|a, b| {
        let x = a.down.saturating_add(a.up);
        let y = b.down.saturating_add(b.up);
        y.cmp(&x).then_with(|| a.name.cmp(&b.name))
    });
    TodayMerged {
        apps: sorted,
        machine_down: down,
        machine_up: up,
        hours,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, name: &str, down: u64, up: u64) -> UsageRow {
        UsageRow {
            id: id.into(),
            name: name.into(),
            down,
            up,
        }
    }

    #[test]
    fn merge_adds_pending_inside_range_only_and_sorts() {
        let db_apps = vec![row("a", "A", 100, 10), row("b", "B", 5, 1)];
        let db_machine = (105, 11);
        let db_hours = vec![HourRow { hour: 3600, down: 100, up: 10 }];
        let pending = vec![
            UsageBatch {
                hour: 3600,
                apps: vec![row("a", "A", 50, 5), row("c", "C", 7, 7)],
                machine_down: 50,
                machine_up: 5,
            },
            UsageBatch {
                hour: 7200,
                apps: vec![row("d", "D", 999, 0)],
                machine_down: 999,
                machine_up: 0,
            },
        ];
        let merged = merge_today(db_apps, db_machine, db_hours, &pending, 3600, 7200);
        assert_eq!(merged.machine_down, 155);
        assert_eq!(merged.machine_up, 16);
        assert_eq!(merged.apps[0], row("a", "A", 150, 15));
        assert_eq!(merged.apps[1], row("c", "C", 7, 7));
        assert_eq!(merged.apps[2], row("b", "B", 5, 1));
        assert_eq!(merged.hours.get(&3600), Some(&165.0));
        assert!(!merged.hours.contains_key(&7200));
    }

    #[test]
    fn same_total_sorted_by_name() {
        let merged = merge_today(
            vec![row("z", "Zeta", 10, 0), row("a", "Alpha", 5, 5)],
            (15, 5),
            vec![],
            &[],
            0,
            3600,
        );
        assert_eq!(merged.apps[0].name, "Alpha");
        assert_eq!(merged.apps[1].name, "Zeta");
    }

    #[test]
    fn empty_batch() {
        assert!(UsageBatch::default().is_empty());
        assert!(!UsageBatch {
            hour: 0,
            apps: vec![],
            machine_down: 1,
            machine_up: 0
        }
        .is_empty());
    }
}
