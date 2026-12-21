//! 会话粘滞。内存表是运行期权威；库里的 `route_sticky` 只负责「重启恢复」——
//! 每次成功转发写一行、解除时删行、启动时读回未过期的行。管理读取不续期，
//! 清除或改绑后在途请求不得把旧绑定写回来（内存 generation 闸，落盘同受它约束）。

use std::collections::HashMap;
use std::sync::Mutex;

use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::server::{db::Db, logging};

#[derive(Clone)]
struct StickyEntry {
    id: String,
    account_id: String,
    model: String,
    source: String,
    api_key_id: Option<String>,
    api_key_name: Option<String>,
    created_at: i64,
    last_seen: i64,
    ttl_ms: i64,
    hits: u64,
}

#[derive(Clone, Debug)]
pub struct StickyEntryInfo {
    pub id: String,
    pub account_id: String,
    pub model: String,
    pub source: String,
    pub api_key_id: Option<String>,
    pub api_key_name: Option<String>,
    pub created_at: i64,
    pub last_seen: i64,
    pub ttl_ms: i64,
    pub hits: u64,
}

impl From<&StickyEntry> for StickyEntryInfo {
    fn from(entry: &StickyEntry) -> Self {
        Self {
            id: entry.id.clone(),
            account_id: entry.account_id.clone(),
            model: entry.model.clone(),
            source: entry.source.clone(),
            api_key_id: entry.api_key_id.clone(),
            api_key_name: entry.api_key_name.clone(),
            created_at: entry.created_at,
            last_seen: entry.last_seen,
            ttl_ms: entry.ttl_ms,
            hits: entry.hits,
        }
    }
}

#[derive(Default)]
struct StickyTable {
    entries: HashMap<String, StickyEntry>,
    generation: u64,
}

#[derive(Default)]
pub(super) struct StickySessions {
    table: Mutex<StickyTable>,
    /// 落盘句柄（与账号存储共用同一个连接）。`None` = 库不可用或单测，
    /// 退化为纯内存，语义与落盘前一致。
    db: Option<Db>,
}

pub(super) fn entry_id(key: &str, model: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(model.trim().to_ascii_lowercase().as_bytes());
    hasher.update(b"\0");
    hasher.update(key.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn entry_to_json(entry: &StickyEntry, now: i64, effective_ttl: i64) -> Value {
    let expires_at = entry.last_seen + effective_ttl;
    json!({
        "id": entry.id,
        "keyPreview": format!("{}…", &entry.id[..12]),
        "accountId": crate::server::core::routing_groups::account_key(&entry.account_id),
        "candidateId": entry.account_id,
        "memberId": crate::server::core::routing_groups::member_key(&entry.account_id),
        "model": entry.model,
        "source": entry.source,
        "apiKeyId": entry.api_key_id,
        "apiKeyName": entry.api_key_name,
        "createdAt": entry.created_at,
        "lastSeen": entry.last_seen,
        "expiresAt": expires_at,
        "remainingMs": (expires_at - now).max(0),
        "hits": entry.hits,
    })
}

impl StickySessions {
    /// 启动构造：把库里未过期的绑定读回内存，过期的行顺手清掉。
    ///
    /// 过期口径与运行期一致（`last_seen + ttl_ms`）；配置随后把 TTL 调小时，
    /// 列表/查找仍按 `min(当前配置, 行内 ttl)` 收口。
    pub(super) fn load(db: Option<Db>, now: i64) -> Self {
        let sessions = Self { table: Mutex::new(StickyTable::default()), db };
        let Some(db) = sessions.db.as_ref() else { return sessions };
        let rows = db.with(|conn| prune_expired(conn, now).and_then(|_| read_rows(conn)));
        let rows = match rows {
            Some(Ok(rows)) => rows,
            Some(Err(error)) => {
                logging::log("[Sticky]", &format!("会话粘滞记录读取失败，按空表启动: {error}"));
                return sessions;
            }
            None => {
                logging::log("[Sticky]", "会话粘滞记录读取失败：数据库不可用，按空表启动");
                return sessions;
            }
        };
        {
            let Ok(mut table) = sessions.table.lock() else { return sessions };
            for entry in rows {
                table.entries.insert(entry.id.clone(), entry);
            }
            // 与运行期同一上限：异常大的表只留最近使用的 1 万条。
            if table.entries.len() > 10_000 {
                let mut kept: Vec<StickyEntry> = table.entries.values().cloned().collect();
                kept.sort_by_key(|entry| std::cmp::Reverse(entry.last_seen));
                let keep: std::collections::HashSet<String> =
                    kept.into_iter().take(10_000).map(|entry| entry.id).collect();
                table.entries.retain(|id, _| keep.contains(id));
            }
        }
        sessions
    }

    pub(super) fn generation(&self) -> u64 {
        self.table.lock().map(|table| table.generation).unwrap_or(0)
    }

    pub(super) fn lookup(&self, key: &str, model: &str, now: i64, ttl_ms: i64) -> Option<String> {
        if key.is_empty() || ttl_ms <= 0 { return None; }
        let id = entry_id(key, model);
        let mut table = self.table.lock().ok()?;
        table.entries.retain(|_, entry| now.saturating_sub(entry.last_seen) <= entry.ttl_ms);
        let entry = table.entries.get_mut(&id)?;
        if now.saturating_sub(entry.last_seen) > ttl_ms {
            table.entries.remove(&id);
            return None;
        }
        entry.last_seen = now;
        entry.ttl_ms = ttl_ms;
        entry.hits = entry.hits.saturating_add(1);
        Some(entry.account_id.clone())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn bind(
        &self, key: &str, model: &str, account_id: &str, source: &str,
        api_key_id: Option<&str>, api_key_name: Option<&str>,
        now: i64, ttl_ms: i64, generation: u64,
    ) {
        if key.is_empty() || account_id.is_empty() || ttl_ms <= 0 { return; }
        // 内存先行（写库放在释放锁之后：不让 SQLite 的等待挡住选路）。
        let (saved, dropped) = {
            let Ok(mut table) = self.table.lock() else { return };
            if table.generation != generation { return; }
            let mut dropped = Vec::new();
            table.entries.retain(|id, entry| {
                let keep = now.saturating_sub(entry.last_seen) <= entry.ttl_ms;
                if !keep { dropped.push(id.clone()); }
                keep
            });
            let id = entry_id(key, model);
            if table.entries.len() >= 10_000 && !table.entries.contains_key(&id) {
                if let Some(oldest) = table.entries.iter().min_by_key(|(_, entry)| entry.last_seen)
                    .map(|(id, _)| id.clone())
                {
                    table.entries.remove(&oldest);
                    dropped.push(oldest);
                }
            }
            let key_id = api_key_id.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            let key_name = api_key_name.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            let entry = table.entries.entry(id.clone()).or_insert_with(|| StickyEntry {
                id, account_id: account_id.to_string(), model: model.to_string(),
                source: source.to_string(), api_key_id: key_id.clone(), api_key_name: key_name.clone(),
                created_at: now, last_seen: now, ttl_ms, hits: 0,
            });
            entry.account_id = account_id.to_string();
            if key_id.is_some() {
                entry.api_key_id = key_id;
                entry.api_key_name = key_name;
            }
            entry.last_seen = now;
            entry.ttl_ms = ttl_ms;
            (entry.clone(), dropped)
        };
        let Some(db) = self.db.as_ref() else { return };
        // 世代在「内存写入」与「落盘」之间被 clear() 推进过：这一行已经作废，不能再
        // 写回库 —— 否则用户刚清掉的绑定会在重启后复活（内存闸只挡住内存那一半）。
        if self.generation() != generation { return; }
        for id in &dropped {
            log_failure(db.with(|conn| remove_by_id(conn, id)), "清理过期/淘汰行");
        }
        log_failure(db.with(|conn| write_row(conn, &saved)), "写入");
    }

    pub(super) fn get(&self, id: &str, now: i64, ttl_for: impl Fn(&str) -> i64) -> Option<StickyEntryInfo> {
        if id.is_empty() { return None; }
        let Ok(mut table) = self.table.lock() else { return None };
        table.entries.retain(|_, entry| {
            let ttl = ttl_for(&entry.model).min(entry.ttl_ms);
            ttl > 0 && now.saturating_sub(entry.last_seen) <= ttl
        });
        table.entries.get(id).map(StickyEntryInfo::from)
    }

    /// 手动强制改绑某条活跃粘滞会话到指定候选，并递增世代防止在途请求覆盖。
    pub(super) fn rebind(
        &self, id: &str, candidate_id: &str, now: i64, ttl_for: impl Fn(&str) -> i64,
    ) -> Option<StickyEntryInfo> {
        if id.is_empty() || candidate_id.is_empty() { return None; }
        let saved = {
            let Ok(mut table) = self.table.lock() else { return None };
            table.entries.retain(|_, entry| {
                let ttl = ttl_for(&entry.model).min(entry.ttl_ms);
                ttl > 0 && now.saturating_sub(entry.last_seen) <= ttl
            });
            let updated = {
                let entry = table.entries.get_mut(id)?;
                let ttl = ttl_for(&entry.model);
                if ttl <= 0 {
                    table.entries.remove(id);
                    return None;
                }
                entry.account_id = candidate_id.to_string();
                entry.last_seen = now;
                entry.ttl_ms = ttl;
                StickyEntryInfo::from(&*entry)
            };
            let saved = table.entries.get(id).cloned();
            table.generation = table.generation.wrapping_add(1);
            (updated, saved)
        };
        let (updated, saved) = saved;
        if let (Some(entry), Some(db)) = (saved, self.db.as_ref()) {
            log_failure(db.with(|conn| write_row(conn, &entry)), "改绑");
        }
        Some(updated)
    }

    pub(super) fn list(&self, model: Option<&str>, now: i64, ttl_for: impl Fn(&str) -> i64) -> Vec<Value> {
        let (values, expired) = {
            let Ok(mut table) = self.table.lock() else { return Vec::new() };
            let mut expired = Vec::new();
            table.entries.retain(|id, entry| {
                let ttl = ttl_for(&entry.model).min(entry.ttl_ms);
                let keep = ttl > 0 && now.saturating_sub(entry.last_seen) <= ttl;
                if !keep { expired.push(id.clone()); }
                keep
            });
            let mut entries: Vec<&StickyEntry> = table.entries.values()
                .filter(|entry| model.map_or(true, |model| entry.model.eq_ignore_ascii_case(model)))
                .collect();
            entries.sort_by_key(|entry| std::cmp::Reverse(entry.last_seen));
            let values: Vec<Value> = entries.into_iter().map(|entry| {
                let effective_ttl = ttl_for(&entry.model).min(entry.ttl_ms);
                entry_to_json(entry, now, effective_ttl)
            }).collect();
            (values, expired)
        };
        if let Some(db) = self.db.as_ref() {
            for id in &expired {
                log_failure(db.with(|conn| remove_by_id(conn, id)), "清理过期行");
            }
        }
        values
    }

    /// 某个候选失败后解除该会话的绑定（仅当绑定的正是这个候选且世代未变）。
    ///
    /// 落库也要跟着删：退避 / 垫底是纯内存状态、重启即清零，库里那一行留着的话，
    /// 重启后刚失败的账号会被重新绑回这个会话。
    pub(super) fn forget(&self, key: &str, model: &str, candidate: &str, generation: u64) {
        if key.is_empty() || candidate.is_empty() { return; }
        let removed = {
            let Ok(mut table) = self.table.lock() else { return };
            if table.generation != generation { return; }
            let id = entry_id(key, model);
            if table.entries.get(&id).is_some_and(|entry| entry.account_id == candidate) {
                table.entries.remove(&id);
                Some(id)
            } else {
                None
            }
        };
        if let (Some(id), Some(db)) = (removed, self.db.as_ref()) {
            log_failure(db.with(|conn| remove_by_id(conn, &id)), "解绑");
        }
    }

    pub(super) fn clear(&self, id: Option<&str>, model: Option<&str>) -> usize {
        let cleared = {
            let Ok(mut table) = self.table.lock() else { return 0 };
            let before = table.entries.len();
            table.entries.retain(|key, entry| {
                !(id.map_or(true, |id| id == key)
                    && model.map_or(true, |model| entry.model.eq_ignore_ascii_case(model)))
            });
            table.generation = table.generation.wrapping_add(1);
            before - table.entries.len()
        };
        // 库里可能还留着已过期待清的行，解除时一并删掉（不只删内存里数到的）。
        if let Some(db) = self.db.as_ref() {
            log_failure(db.with(|conn| remove_matching(conn, id, model)), "解除");
        }
        cleared
    }
}

fn prune_expired(conn: &Connection, now: i64) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM route_sticky WHERE last_seen + ttl_ms <= ?1", [now])
}

fn read_rows(conn: &Connection) -> rusqlite::Result<Vec<StickyEntry>> {
    let mut statement = conn.prepare(
        "SELECT id, account_id, model, source, created_at, last_seen, ttl_ms, hits, api_key_id, api_key_name FROM route_sticky",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(StickyEntry {
            id: row.get(0)?,
            account_id: row.get(1)?,
            model: row.get(2)?,
            source: row.get(3)?,
            created_at: row.get(4)?,
            last_seen: row.get(5)?,
            ttl_ms: row.get(6)?,
            hits: row.get::<_, i64>(7)?.max(0) as u64,
            api_key_id: row.get(8)?,
            api_key_name: row.get(9)?,
        })
    })?;
    rows.collect()
}

fn write_row(conn: &Connection, entry: &StickyEntry) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO route_sticky (id, account_id, model, source, created_at, last_seen, ttl_ms, hits, api_key_id, api_key_name)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET account_id = excluded.account_id, model = excluded.model,
             source = excluded.source, last_seen = excluded.last_seen, ttl_ms = excluded.ttl_ms,
             hits = excluded.hits, api_key_id = excluded.api_key_id, api_key_name = excluded.api_key_name",
        rusqlite::params![
            entry.id, entry.account_id, entry.model, entry.source, entry.created_at,
            entry.last_seen, entry.ttl_ms, entry.hits as i64, entry.api_key_id, entry.api_key_name,
        ],
    )
}

fn remove_by_id(conn: &Connection, id: &str) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM route_sticky WHERE id = ?1", [id])
}

/// 与内存 `clear` 的 retain 同一口径：id / 模型（不区分大小写）都为给定时取交集。
fn remove_matching(conn: &Connection, id: Option<&str>, model: Option<&str>) -> rusqlite::Result<usize> {
    match (id, model) {
        (Some(id), Some(model)) => conn.execute(
            "DELETE FROM route_sticky WHERE id = ?1 AND model = ?2 COLLATE NOCASE",
            rusqlite::params![id, model],
        ),
        (Some(id), None) => conn.execute("DELETE FROM route_sticky WHERE id = ?1", [id]),
        (None, Some(model)) => conn.execute(
            "DELETE FROM route_sticky WHERE model = ?1 COLLATE NOCASE",
            [model],
        ),
        (None, None) => conn.execute("DELETE FROM route_sticky", []),
    }
}

fn log_failure(result: Option<rusqlite::Result<usize>>, action: &str) {
    match result {
        None => logging::log("[Sticky]", &format!("会话粘滞{action}落盘失败：数据库不可用（本进程内仍生效）")),
        Some(Err(error)) => logging::log("[Sticky]", &format!("会话粘滞{action}落盘失败: {error}")),
        Some(Ok(_)) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::server::db::schema_fork::ROUTE_STICKY).unwrap();
        conn
    }

    fn entry(id: &str, model: &str, account_id: &str, last_seen: i64) -> StickyEntry {
        StickyEntry {
            id: id.to_string(),
            account_id: account_id.to_string(),
            model: model.to_string(),
            source: "content-hash".to_string(),
            api_key_id: None,
            api_key_name: None,
            created_at: last_seen,
            last_seen,
            ttl_ms: 60_000,
            hits: 2,
        }
    }

    /// UPSERT：同一 id 再写一次是更新而不是新行，created_at 保留首次值。
    #[test]
    fn writing_the_same_id_updates_the_row() {
        let conn = memory_conn();
        write_row(&conn, &entry("id-a", "m1", "trae:a1", 100)).unwrap();
        let mut newer = entry("id-a", "m1", "trae:a2", 200);
        newer.created_at = 100;
        write_row(&conn, &newer).unwrap();

        let rows = read_rows(&conn).unwrap();
        assert_eq!(rows.len(), 1, "同一 id 应当只有一行");
        assert_eq!(rows[0].account_id, "trae:a2");
        assert_eq!(rows[0].last_seen, 200);
        assert_eq!(rows[0].created_at, 100, "重绑不覆盖创建时刻");
    }

    /// 启动清理只删过期行（last_seen + ttl_ms 之后的才算过期）。
    #[test]
    fn pruning_drops_only_expired_rows() {
        let conn = memory_conn();
        write_row(&conn, &entry("fresh", "m1", "trae:a1", 100_000)).unwrap();
        write_row(&conn, &entry("expired", "m1", "trae:a2", 0)).unwrap();

        prune_expired(&conn, 120_000).unwrap();
        let rows = read_rows(&conn).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "fresh");
    }

    /// 解除与内存 retain 同口径：id 与模型（不区分大小写）同时给定时取交集。
    #[test]
    fn removal_mirrors_the_memory_clear() {
        let conn = memory_conn();
        write_row(&conn, &entry("id-a", "DeepSeek-Flash", "trae:a1", 1)).unwrap();
        write_row(&conn, &entry("id-b", "deepseek-flash", "trae:a2", 1)).unwrap();
        write_row(&conn, &entry("id-c", "other", "trae:a3", 1)).unwrap();

        assert_eq!(remove_matching(&conn, Some("id-a"), None).unwrap(), 1);
        assert_eq!(remove_matching(&conn, None, Some("deepseek-flash")).unwrap(), 1, "模型名不区分大小写");
        assert_eq!(remove_matching(&conn, None, None).unwrap(), 1);

        // id 与模型不匹配时（交集为空）不误删
        write_row(&conn, &entry("id-d", "other", "trae:a4", 1)).unwrap();
        assert_eq!(remove_matching(&conn, Some("id-d"), Some("missing")).unwrap(), 0);
        assert_eq!(read_rows(&conn).unwrap().len(), 1);
    }

    #[test]
    fn forget_removes_only_matching_candidate_in_current_generation() {
        let sticky = StickySessions::default();
        let gen = sticky.generation();
        sticky.bind("k1", "m1", "a1", "test", None, None, 1000, 60_000, gen);
        // 候选不匹配时不解绑（避免覆盖新成功绑定的候选）
        sticky.forget("k1", "m1", "a2", gen);
        assert_eq!(sticky.lookup("k1", "m1", 1001, 60_000).as_deref(), Some("a1"));
        // 世代过期时不解绑
        sticky.forget("k1", "m1", "a1", gen.wrapping_add(1));
        assert_eq!(sticky.lookup("k1", "m1", 1002, 60_000).as_deref(), Some("a1"));
        // 匹配候选且同世代时立即解绑
        sticky.forget("k1", "m1", "a1", gen);
        assert!(sticky.lookup("k1", "m1", 1003, 60_000).is_none());
    }

    #[test]
    fn bind_records_api_key_metadata_in_get_and_list() {
        let sticky = StickySessions::default();
        let gen = sticky.generation();
        sticky.bind("k1", "deepseek-v4.1-flash", "acc-1", "header", Some("key-123"), Some("生产 Key"), 1000, 60_000, gen);
        let id = entry_id("k1", "deepseek-v4.1-flash");
        let info = sticky.get(&id, 1500, |_| 60_000).expect("entry should exist");
        assert_eq!(info.api_key_id.as_deref(), Some("key-123"));
        assert_eq!(info.api_key_name.as_deref(), Some("生产 Key"));
        let listed = sticky.list(None, 1500, |_| 60_000);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["apiKeyId"].as_str(), Some("key-123"));
        assert_eq!(listed[0]["apiKeyName"].as_str(), Some("生产 Key"));
    }

    #[test]
    fn rebind_updates_candidate_and_prevents_stale_generation_clobber() {
        let sticky = StickySessions::default();
        let gen_before = sticky.generation();
        sticky.bind("k1", "m1", "a1", "test", Some("key-1"), Some("主 Key"), 1000, 60_000, gen_before);
        let id = entry_id("k1", "m1");
        let rebound = sticky.rebind(&id, "a2", 2000, |_| 60_000).expect("rebind should succeed");
        assert_eq!(rebound.account_id, "a2");
        assert_eq!(rebound.api_key_id.as_deref(), Some("key-1"));
        assert_ne!(sticky.generation(), gen_before);
        // 旧世代的在途请求不得覆写或清除新绑定
        sticky.bind("k1", "m1", "a1", "test", Some("key-1"), Some("主 Key"), 2100, 60_000, gen_before);
        sticky.forget("k1", "m1", "a2", gen_before);
        assert_eq!(sticky.lookup("k1", "m1", 2200, 60_000).as_deref(), Some("a2"));
    }
}
