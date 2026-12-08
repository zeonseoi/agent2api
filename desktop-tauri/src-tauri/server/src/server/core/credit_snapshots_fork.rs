//! 积分快照的 fork 补充：给「读数里没有 `wallets[].creditUsed`」的提供商合成一条
//! **合计钱包**，再交给官方 `credit_snapshots::record` 落库。
//!
//! ── 为什么需要它 ────────────────────────────────────────────
//! 官方只认 CodeArts 那种形状（`wallets[]` 每个钱包自带 `creditUsed`），报表
//! 「积分消耗」卡因此只出得了 CodeArts 的数。实测（2026-12-08，本机 8 个插件的
//! 余额读数）能拿到「已用量」的还有两种形状：
//!   · `quotaSources[]` 带 `used` + `total`/`remaining` —— Trae、百度搭子；
//!   · `credits[]` / `packages[]` 积分包带 `used` —— WorkBuddy 国内版 / 国际版。
//!
//! ── 刻意不做的事 ────────────────────────────────────────────
//! 只有剩余量的（LobsterAI / Loomy / QuWork / 小浣熊）**不合成**：把剩余量差分当
//! 消耗，会把每日赠送额度（Loomy 每日 5000、小浣熊每日 1800、LobsterAI 每日登录
//! 100×N）算成「重置」，数字就不再是消耗。缺已用量就宁可没有，不猜 0。
//!
//! ── 落点为什么是「合成一条合计钱包」 ────────────────────────
//! 官方的去重（`should_write`）、名册、裁剪、按天汇总、重置判定全部以
//! [`credit_snapshots::TOTAL_WALLET`] 为键。合成结果写进同一个 `wallet_type`，
//! 这些机制就一行都不用改，本文件只负责「从读数里取哪三个数」。
//! 上游形状（含 `creditUsed` 的钱包）原样转交，不叠加 —— 否则同一个账号会被记两遍。

use serde_json::{json, Value};

use super::credit_snapshots;

/// 一条合计钱包的三个读数（单位：积分）。
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Total {
    used: f64,
    remaining: f64,
    total: f64,
}

/// 余额查询成功后写快照（`usage_records::write_result` 的成功分支调用）。
pub fn record(account_id: &str, usage: &Value, now_ms: i64) {
    let payload = normalized_usage(usage);
    match payload {
        // 合成一条合计钱包；其余字段官方不读。
        Some(normalized) => credit_snapshots::record(account_id, &normalized, now_ms),
        // 官方形状或没有可用来源：原样交给官方（没有钱包时它自己会什么都不写）。
        None => credit_snapshots::record(account_id, usage, now_ms),
    }
}

/// 读数能否合成一条合计钱包；不能则返回 `None`（交给官方按原样处理）。
fn normalized_usage(usage: &Value) -> Option<Value> {
    if has_credit_used_wallet(usage) {
        return None;
    }
    let total = from_quota_sources(usage).or_else(|| from_packs(usage))?;
    Some(json!({
        "wallets": [{
            "type": credit_snapshots::TOTAL_WALLET,
            "creditUsed": total.used,
            "creditRemaining": total.remaining,
            "creditTotal": total.total,
        }],
    }))
}

/// 读数里已经有带 `creditUsed` 的钱包（CodeArts）：官方口径优先，不叠加。
fn has_credit_used_wallet(usage: &Value) -> bool {
    usage.get("wallets").and_then(Value::as_array).is_some_and(|wallets| {
        wallets.iter().any(|wallet| finite(wallet.get("creditUsed")).is_some())
    })
}

/// 账号级汇总：`quotaSources[]` 里带 `used` 的积分条目。
///
/// 只认**恰好一条**：多条同时带 `used` 时分不清哪条是账号合计、哪几条是它的子项
/// （CodeArts 就是「合计 + 三个子钱包」），相加会重复计 —— 宁可这一轮不写。
fn from_quota_sources(usage: &Value) -> Option<Total> {
    let sources = usage.get("quotaSources").and_then(Value::as_array)?;
    let mut picked: Option<Total> = None;
    for source in sources {
        if source.get("unlimited") == Some(&Value::Bool(true)) { continue; }
        if source.get("localOnly") == Some(&Value::Bool(true)) { continue; }
        let Some(used) = finite(source.get("used")) else { continue };
        if !credit_unit(source.get("unit")) { continue; }
        if picked.is_some() { return None; }
        let remaining = finite(source.get("remaining")).unwrap_or(0.0);
        // 上游只给 used + remaining 时用两者之和当总量：差分只看已用量，总量缺失不影响消耗。
        let total = finite(source.get("total")).unwrap_or(used + remaining);
        picked = Some(Total { used, remaining, total });
    }
    picked
}

/// 积分包求和：`credits[]`（空时看 `packages[]`）里带 `used` 的包。
///
/// 占位行（无 `used`）与 `snapshot` / `record` / `daily` / `unlimited` 行都不参与：
/// 前者不是可消耗的额度，后几类是快照或周期读数，混进来会让差分乱跳。
fn from_packs(usage: &Value) -> Option<Total> {
    let packs = usage.get("credits").and_then(Value::as_array).filter(|rows| !rows.is_empty())
        .or_else(|| usage.get("packages").and_then(Value::as_array))?;
    let mut total = Total::default();
    let mut found = false;
    for pack in packs {
        if ["snapshot", "record", "daily", "unlimited"].iter().any(|key| pack.get(*key) == Some(&Value::Bool(true))) {
            continue;
        }
        let Some(used) = finite(pack.get("used")) else { continue };
        if !credit_unit(pack.get("unit")) { continue; }
        let remaining = finite(pack.get("remain"))
            .or_else(|| finite(pack.get("remaining")))
            .unwrap_or(0.0);
        total.used += used;
        total.remaining += remaining;
        total.total += finite(pack.get("total")).unwrap_or(used + remaining);
        found = true;
    }
    found.then_some(total)
}

/// 数值读数：只认 JSON 数字且必须有限（与官方 `finite` 同一口径，字符串不猜）。
fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|value| value.is_finite())
}

/// 单位是否积分类。缺单位按积分处理（WorkBuddy 的积分包就不带 `unit`），
/// 明确是别的单位（`¥` / `次` / `%`）一律不参与 —— 报表整张卡都以积分计。
fn credit_unit(unit: Option<&Value>) -> bool {
    match unit.and_then(Value::as_str).map(str::trim) {
        None | Some("") => true,
        Some(text) => matches!(text.to_ascii_lowercase().as_str(), "积分" | "credit" | "credits" | "point" | "points"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total_of(usage: Value) -> Option<Total> {
        let normalized = normalized_usage(&usage)?;
        let wallet = &normalized["wallets"][0];
        assert_eq!(wallet["type"], credit_snapshots::TOTAL_WALLET, "必须写进官方合计钱包类型");
        Some(Total {
            used: wallet["creditUsed"].as_f64().unwrap(),
            remaining: wallet["creditRemaining"].as_f64().unwrap(),
            total: wallet["creditTotal"].as_f64().unwrap(),
        })
    }

    /// 百度搭子：账号级汇总（5700/7000）与积分包合计（5000/6300）对不上时按账号级走。
    /// 数值取自本机真实读数（2026-12-08）。
    #[test]
    fn quota_source_wins_over_packs() {
        let usage = json!({
            "quotaSources": [
                { "label": "搭子积分", "unit": "积分", "remaining": 1300, "total": 7000, "used": 5700, "unlimited": false },
            ],
            "credits": [
                { "name": "包一", "unit": "积分", "remain": 800, "total": 3800, "used": 3000 },
                { "name": "包二", "unit": "积分", "remain": 500, "total": 2500, "used": 2000 },
            ],
        });
        assert_eq!(total_of(usage), Some(Total { used: 5700.0, remaining: 1300.0, total: 7000.0 }));
    }

    /// WorkBuddy：`quotaSources` 只给剩余量（没有 used），回落到积分包求和。
    #[test]
    fn packs_sum_when_quota_source_has_no_used() {
        let usage = json!({
            "totalLeft": 3654,
            "planLeft": 500,
            "bonusLeft": 3154,
            "quotaSources": [
                { "label": "可用积分", "unit": "积分", "remaining": 3654, "total": null, "used": null, "unlimited": false },
            ],
            "credits": [
                { "name": "体验版", "total": 500, "remain": 500, "used": 0, "expireAt": 1, "refreshAt": 2 },
                { "name": "裂变包", "total": 6802, "remain": 3154.78, "used": 3647.22 },
            ],
        });
        assert_eq!(
            total_of(usage),
            Some(Total { used: 3647.22, remaining: 3654.78, total: 7302.0 }),
            "缺单位按积分处理；Σused / Σtotal / Σremain"
        );
    }

    /// CodeArts 已有 `creditUsed` 钱包：不合成，原样交给官方（否则同一个账号记两遍）。
    #[test]
    fn official_wallet_shape_is_left_alone() {
        let usage = json!({
            "wallets": [
                { "type": "meter:usageTotalPackageCredit", "creditUsed": 12.5, "creditRemaining": 337.5, "creditTotal": 350 },
            ],
            "quotaSources": [{ "label": "可用积分", "unit": "积分", "remaining": 350, "used": 12.5, "total": 350 }],
        });
        assert!(normalized_usage(&usage).is_none());
    }

    /// 只有剩余量的四家（LobsterAI / Loomy / QuWork / 小浣熊）：不合成。
    #[test]
    fn remaining_only_readings_are_not_synthesized() {
        let usage = json!({
            "available": 19998,
            "quotaSources": [
                { "label": "账号主额度", "unit": "积分", "remaining": 19998, "total": null, "used": null },
                { "label": "每日赠送积分", "unit": "积分", "remaining": 5000, "total": null, "used": null },
            ],
            "credits": [{ "name": "永久积分", "remain": 14998 }],
        });
        assert!(normalized_usage(&usage).is_none());
    }

    /// 多条同时带 `used` 的额度来源分不清合计与子项，不猜。
    #[test]
    fn multiple_quota_sources_with_used_are_skipped() {
        let usage = json!({
            "quotaSources": [
                { "label": "合计", "unit": "积分", "remaining": 100, "total": 300, "used": 200 },
                { "label": "子项", "unit": "积分", "remaining": 100, "total": 300, "used": 200 },
            ],
        });
        assert!(normalized_usage(&usage).is_none());
    }

    /// 非积分单位与无限额度不参与；快照 / 周期行不参与。
    #[test]
    fn non_credit_units_and_placeholder_rows_are_skipped() {
        let usage = json!({
            "quotaSources": [
                { "label": "次数包", "unit": "次", "remaining": 10, "total": 100, "used": 90 },
                { "label": "无限额度", "unit": "积分", "remaining": 0, "used": 5, "unlimited": true },
            ],
            "credits": [
                { "name": "占位行", "total": null, "remain": null },
                { "name": "快照行", "snapshot": true, "used": 999, "remain": 1 },
                { "name": "真实包", "used": 3.5, "remain": 6.5, "total": 10 },
            ],
        });
        assert_eq!(total_of(usage), Some(Total { used: 3.5, remaining: 6.5, total: 10.0 }));
    }

    /// Trae：`quotaSources`、wallet、积分包三处一致，按账号级汇总取。
    #[test]
    fn trae_quota_source_is_used() {
        let usage = json!({
            "quotaSources": [
                { "label": "积分池", "unit": "积分", "remaining": 4055.78, "total": 4568, "used": 512.22, "unlimited": false },
            ],
            "wallets": [
                { "type": "credits_pool", "unit": "积分", "used": 512.22, "total": 4568, "balance": 4055.78 },
                { "type": "solo_parallel", "balance": 1 },
            ],
            "credits": [{ "name": "包", "remain": 4055.78, "total": 4568, "used": 512.22 }],
        });
        assert_eq!(total_of(usage), Some(Total { used: 512.22, remaining: 4055.78, total: 4568.0 }));
    }
}
