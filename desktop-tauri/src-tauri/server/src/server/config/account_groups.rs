//! 账号统一排序组：把多家的账号放进同一块，让「积分到期近→远 / 余额大优先」
//! 这类规则跨家生效。
//!
//! ── 它只影响路由，不影响任何后台任务 ─────────────────────────
//! 组只是一份**账号 id 的引用列表**：账号记录、`provider` 字段、凭证、签到、
//! 余额查询、旅行、成长任务全都不动。本模块产出的顺序只在**转发选路读取时**
//! 计算一次（见 `account_order::routing_sorting`），**不写回 `priority` 列** ——
//! 所以账号页的组顺位、队列拖拽、`apply_priorities` 全部照旧。
//!
//! 这条边界不是靠约定，而是数据上就没有：后台任务读的是账号集合
//! （`list_accounts` / `provider_account_ids`），从来没有读过这里。
//!
//! ── 为什么一个账号只能属于一个组 ─────────────────────────────
//! 归块必须是唯一的：同一个账号落在两个块里，一次请求可能对它试两次。
//! 校验见 [`validate`]。

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{RuntimeConfig, CONFIG};

pub const KEY_ACCOUNT_GROUPS: &str = "accountGroups";
pub const MAX_GROUPS: usize = 64;
pub const MAX_GROUP_ACCOUNTS: usize = 2_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountGroup {
    /// 组的稳定标识（也是 `accountSort` 里规则集的键）。
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub accounts: Vec<String>,
}

pub type AccountGroups = BTreeMap<String, AccountGroup>;

pub fn validate(groups: &AccountGroups) -> Result<(), String> {
    if groups.len() > MAX_GROUPS {
        return Err(format!("统一排序组最多允许 {MAX_GROUPS} 个"));
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for (id, group) in groups {
        if id.is_empty() || id.len() > 128 || !id.bytes().all(|ch| ch.is_ascii_alphanumeric() || b"-_.".contains(&ch)) {
            return Err("统一排序组标识无效".to_string());
        }
        if group.id != *id {
            return Err("统一排序组标识不一致".to_string());
        }
        if group.name.trim().is_empty() || group.name.chars().count() > 64
            || group.name.chars().any(char::is_control)
        {
            return Err("组名不能为空或超过 64 个字符".to_string());
        }
        if group.accounts.len() > MAX_GROUP_ACCOUNTS {
            return Err(format!("一个统一排序组最多允许 {MAX_GROUP_ACCOUNTS} 个账号"));
        }
        for account in &group.accounts {
            if account.is_empty() || account.trim() != account || account.len() > 256
                || account.chars().any(char::is_control)
            {
                return Err("账号标识包含空白或非法字符".to_string());
            }
            if !seen.insert(account) {
                return Err(format!("账号「{account}」同时属于多个统一排序组"));
            }
        }
    }
    Ok(())
}

pub(crate) fn from_raw(raw: &Map<String, Value>) -> Arc<AccountGroups> {
    let groups = raw.get(KEY_ACCOUNT_GROUPS).and_then(Value::as_array).map(|items| {
        items.iter().take(MAX_GROUPS).filter_map(|item| {
            let group = serde_json::from_value::<AccountGroup>(item.clone()).ok()?;
            (!group.id.is_empty()).then(|| (group.id.clone(), group))
        }).collect::<AccountGroups>()
    }).unwrap_or_default();
    // 手改 config.json / 备份恢复进来的数据没走过保存路径的校验（那三道在
    // `api::accounts_sort`）：同一账号落两组、或组 id 与真实 provider 撞名，都会
    // 让一次请求把同一个账号试两遍（见模块头）。不合法就整份丢弃，宁可退回
    // 「没有组」，也不带着坏数据去选路。账号是否真实存在在这里查不了（配置层
    // 拿不到账号库），但一个不存在的 id 只是永远匹配不上，不会产生副作用。
    let clash = groups.keys().find(|id| {
        crate::server::core::providers::is_known_provider_id(id)
            || crate::server::core::custom_providers::is_custom_provider_id(id)
    });
    let reason = validate(&groups).err().or_else(|| {
        clash.map(|id| format!("组标识「{id}」与提供商同名"))
    });
    if let Some(reason) = reason {
        crate::server::logging::log("[AccountGroups]", &format!("统一排序组配置不合法，已忽略：{reason}"));
        return Arc::new(AccountGroups::new());
    }
    Arc::new(groups)
}

pub fn groups() -> Arc<AccountGroups> {
    CONFIG.read().ok()
        .and_then(|guard| guard.as_ref().map(|config| config.account_groups.clone()))
        .unwrap_or_default()
}

/// 账号 id → 所属组 id。选路时按它归块。
pub fn group_of(groups: &AccountGroups) -> BTreeMap<String, String> {
    groups.values().flat_map(|group| {
        group.accounts.iter().map(move |account| (account.clone(), group.id.clone()))
    }).collect()
}

/// 整组写入（`groups` 为空数组 = 清空）。校验在落盘前完成。
pub fn save(groups: AccountGroups) -> Result<(), String> {
    validate(&groups)?;
    let items: Vec<Value> = groups.values()
        .map(|group| serde_json::to_value(group).unwrap_or(Value::Null))
        .collect();
    let saved = super::update(|config: &mut RuntimeConfig| {
        config.raw.insert(KEY_ACCOUNT_GROUPS.to_string(), Value::Array(items));
        config.account_groups = Arc::new(groups);
    });
    if !saved { return Err("统一排序组落盘失败，本次修改仅在当前进程生效".to_string()); }
    Ok(())
}

/// 从组配置里摘掉不在 `known` 中的账号 id（已被删除等），返回被摘掉的 id（去重、按出现顺序）。
/// 只改传入的副本，不写盘 —— 由调用方决定何时落盘。
pub(crate) fn prune_missing(groups: &mut AccountGroups, known: &HashSet<String>) -> Vec<String> {
    let mut removed: Vec<String> = Vec::new();
    for group in groups.values_mut() {
        group.accounts.retain(|id| {
            let keep = known.contains(id);
            if !keep && !removed.contains(id) { removed.push(id.clone()); }
            keep
        });
    }
    removed
}

/// 账号删除后把这些 id 从所有统一排序组里摘掉并落盘。
/// 组里没有引用它们时不写盘，也不惊动配置更新。
pub fn remove_accounts(ids: &[String]) {
    if ids.is_empty() { return; }
    let current = groups();
    if current.is_empty() { return; }
    let mut next = (*current).clone();
    let deleted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut changed = false;
    for group in next.values_mut() {
        let before = group.accounts.len();
        group.accounts.retain(|id| !deleted.contains(id.as_str()));
        changed |= group.accounts.len() != before;
    }
    if !changed { return; }
    let items: Vec<Value> = next.values()
        .map(|group| serde_json::to_value(group).unwrap_or(Value::Null))
        .collect();
    let saved = super::update(|config: &mut RuntimeConfig| {
        config.raw.insert(KEY_ACCOUNT_GROUPS.to_string(), Value::Array(items));
        config.account_groups = Arc::new(next);
    });
    if !saved {
        crate::server::logging::log("[AccountGroups]", "统一排序组账号清理未能落盘，本次修改仅在当前进程生效");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_missing_drops_only_unknown_accounts() {
        let mut groups: AccountGroups = [
            ("g1".to_string(), AccountGroup {
                id: "g1".into(), name: "A".into(), accounts: vec!["a1".into(), "gone".into()],
            }),
            ("g2".to_string(), AccountGroup {
                id: "g2".into(), name: "B".into(), accounts: vec!["b1".into()],
            }),
        ].into_iter().collect();
        let known: HashSet<String> = ["a1", "b1"].iter().map(|id| id.to_string()).collect();
        let removed = prune_missing(&mut groups, &known);
        assert_eq!(removed, vec!["gone".to_string()]);
        assert_eq!(groups["g1"].accounts, vec!["a1".to_string()]);
        assert_eq!(groups["g2"].accounts, vec!["b1".to_string()]);
    }

    #[test]
    fn remove_accounts_drops_deleted_ids_from_groups() {
        crate::test_support::isolated(
            concat!(module_path!(), "::remove_accounts_drops_deleted_ids_from_groups"),
            || {
                super::super::init(None);
                let initial: AccountGroups = [
                    ("g1".to_string(), AccountGroup {
                        id: "g1".into(), name: "A".into(), accounts: vec!["a1".into(), "a2".into()],
                    }),
                ].into_iter().collect();
                let _ = save(initial);
                remove_accounts(&["a1".to_string()]);
                let after = groups();
                assert_eq!(after["g1"].accounts, vec!["a2".to_string()]);
            },
        );
    }
}
