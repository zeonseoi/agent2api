//! 思考等级绑定（`mappings[].reasoning`）—— R7，照抄 OmniProxy 的**手动绑定**形态。
//!
//! ── 为什么单独一个文件 ──────────────────────────────────────
//! 与 `cline.rs` 拆出去的同一理由（见那里的模块头）：这一段有自己的候选表、
//! 自己的归一规则、以及一段必须解释清楚的设计取舍（下面那节），与 `mod.rs`
//! 里的「规则机制本身」（禁用 / 隐藏 / 映射的增删改查）不是一回事；
//! 放一起会把 `mod.rs` 推过项目约定的 800 行。
//!
//! ── 这是什么 ──────────────────────────────────────────────
//! 参考 OmniProxy「模型管理 → 思考等级」的手动绑定：**每条映射**可以额外带一个
//! 等级字符串，值取自 [`REASONING_LEVELS`]（就是 OmniProxy 的
//! `GENERIC_REASONING_LEVELS`），也可以填表外的自定义等级（界面上有
//! 「自定义输入」入口）。**缺失 / 空串 = 不覆盖**，即不绑定。
//! 本项目明确**不引入 models.dev 那套自动匹配**（那份实现的另一半是用
//! models.dev 的模型库精确匹配出候选等级，OmniProxy 都没匹配上时才退回这张通用表）。
//!
//! ── 两种绑定形态（单值 / 档位映射）───────────────────────────
//! 旧形态是**一个字符串**（`mappings[].reasoning`）：无条件覆盖客户端档位。
//! 新形态是**一张表**（`mappings[].reasoningMap`）：`[{from, to}]`，把下游档位
//! 翻译成上游档位（如 `max → extra_high`），两者在同一字段上互斥，由
//! [`ReasoningBinding::resolve`] 统一解析：
//!   · 表非空 → 只改命中项；**未命中或客户端没带档位时不注入**（原样透传）；
//!   · 表为空 → 退回单值覆盖，行为与升级前逐字相同。
//! 这样「下游 max 对应上游 extra_high、下游 high 对应上游 high」这类跨家档位
//! 差异可以被显式表达，而不必为了迁就上游把某个档位硬写死。
//!
//! ── 为什么挂在映射条目上（而不是另立一张表）───────────────────
//! 映射是「对外名 → 上游模型」的一条规则，思考等级是这条规则上的**附加改写**，
//! 两者同生共死（删掉映射，等级也就没有承载对象了）。OmniProxy 也是把
//! `reasoning_override` 挂在绑定行上（`model_gateway_mappings.reasoning_override`
//! 列，与 `downstream_model_id` / `provider_id` / `upstream_model` 同一行）。
//! 分开存会多出一张需要按 (alias, target, provider) 三元组同步的表，收益为零。
//! 「三元组相同 = 同一条」的语义也让改等级复用新增映射那条接口
//!（见 `api::model_manage::add_mapping` 的三态说明）。
//!
//! ── 绑定怎么生效（接入点是发送侧那一步按家改写）───────────────
//! 等级与「这一家收哪个模型名」是**同一条映射**上的两个属性，因此两者在**同一处
//! 解析**：`upstream::payload::send_body` 调
//! `catalog::wire_target_for_provider` 拿到 `WireTarget { model, reasoning }`
//! —— `reasoning` 就是**决定了这个发送名的那条映射**上绑的等级（映射改写时是
//! 那一条；本名直发时是名字与之相同的按家条目，见下面第 4 条）—— 再把它交给
//! 承载家的 `ProviderAdapter::reasoning_patch` 翻译成本家上游认识的字段。
//! 一次解析、两个属性同源，这是「A 家的等级不会用到 B 家」的**全部**保证：
//! 跨家串味唯一可能的来源是两处各自解析一次映射，而这里只有一个解析点。
//!
//! ── 各家的翻译规则（有证据的家才接）────────────────────────
//! ```text
//!   catpaw   reasoning_effort ∈ {low, high, max}（上游 resolve_effort 硬校验，
//!            别的值当场 400）。6 档两两归并：
//!              minimal | low   → low
//!              medium  | high  → high
//!              xhigh   | max   → max
//!   qoder    写 reasoning_effort，值**原样**交给 qoder::protocol::resolve_thinking
//!            —— 它按模型自己声明的 efforts 归一与回退（minimal→low、
//!            high|max→xhigh、模型不支持的档位退回该模型默认档）。「这一家收
//!            哪个档位」在 Qoder 是模型级知识，翻译留在那边一份。
//!   workbuddy（插件家）
//!            从当前地区目录读取 supportedEfforts；绑定值不支持时取不高于请求的
//!            最高支持档，无更低档则取最低档。reasoning.effort 无可选表时是固定档。
//!            未声明能力时不注入；恢复宿主目录缓存后再定档。出站归一与默认档补齐
//!            都在插件，最终档位随 chat 计划回传给请求日志。
//!   raccoon / autoclaw / cline
//!            **不接**：三家都不注入档位字段（autoclaw 会改写 `model` 与 system
//!            提示前缀，但那两处与档位无关，见它的 `adapter` / `prompt`），项目里
//!            没有任何证据表明上游认识档位字段。塞一个上游不认识的键不叫
//!            「生效」，只是把未知参数推给上游 —— 适配器的默认实现就是
//!            「不接」，接一家要有一家的证据。
//! ```
//!
//! ── 覆盖边界与不注入的情况 ────────────────────────────────────
//!   1. **`off` / `none`（关闭思考）**：本项目没有安全的表达方式 ——
//!      Qoder 的 `enable_thinking = false` 会让 Qwen3.8 系列行为异常
//!      （思考混进正文，或需要推理时直接断连，见 `qoder::protocol` 模块头），
//!      CatPaw 根本没有「关」这一档。这两档一律不注入（判据
//!      [`is_thinking_off`]），宁可不生效也不发一个会弄坏请求的字段。
//!   2. **表外的自定义等级**：只有适配器确认上游声明了该值才注入；否则跳过。
//!      通用正向档位的归一由各提供商负责，不能拿通用候选表当作上游能力表。
//!   3. **客户端请求体里已经指定了思考档位**：映射绑定是强制覆盖，优先于客户端。
//!      宿主先用移除客户端思考参数的副本询问适配器，兼容仍会让位于客户端的旧插件；
//!      只有适配器确认支持并返回字段与取值后，才清理发送体中的冲突参数并写入绑定。
//!      未绑定、上游不支持或插件调用失败时，客户端参数保持原样。
//!   4. **本名直发**（该家原生承载请求名，`wire_target_for_provider` 的 ①）：
//!      名字不是任何映射给的，此时**只认「名字不变的那条按家映射」**（target
//!      与即将发出的名字相同）。于是：
//!        - 用户为「catpaw 的 kimi-k3」建的 `kimi-k3 → kimi-k3（catpaw）`
//!          这条**同名映射**上的等级**生效**（那是界面能表达「这个名字在这家
//!          用这个等级」的唯一入口）；
//!        - `foo → bar（catpaw）` 与原始 ID `foo` 共用对外名字；同一提供商内
//!          只能启用其中一条。启用映射会关闭 `foo` 的默认绑定，此时发送 `bar`
//!          并使用映射等级；启用默认绑定则发送 `foo` 并使用默认绑定的等级。
//!      判据（名字是否一致）与理由写在 `catalog::wire_target_for_provider` 里。
//!   5. 这家翻译不了（见上表）：适配器返回 `Skip`，不注入、保持原有行为，
//!      并在详细日志里说明原因。
//!
//! 生效与不生效都走 `logging::verbose` 记一行（`upstream::payload` 里），
//! 于是「我绑了为什么不生效」在详细日志里能直接读到答案。
//!
//! ── 下游等级的读取（`read_client_level`）────────────────────
//! 它服务的是**请求日志显示**（下游模型名旁的 `(等级)`），不是转发决策 ——
//! 未覆盖时，客户端参数由各家适配器自己的 resolver 读取。本函数只负责展示，
//! 不参与覆盖判断；适配器确认支持后才提交绑定。

use serde_json::Value;

/// 一条「下游档位 → 上游档位」映射。
///
/// `from` 是下游（客户端）请求里的档位，`to` 是实际发给上游的档位。两者
/// 都只是字符串（上游档位名各家不同，例如 `extra_high` 是 WorkBuddy 的写法），
/// 不做通用表校验 —— 与 [`normalize`] 同一取向：存得下、显示得出，能否注入
/// 由转发侧与各家适配器决定。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReasoningPair {
    pub from: String,
    pub to: String,
}

/// 一条映射上的思考等级绑定。
///
/// 两种形态共存于同一个字段（`mappings[].reasoning` 是旧形态、`reasoningMap`
/// 是新形态），解析规则见 [`Self::resolve`]：
///   · `map` 非空 —— 按下游档位查表，**未命中或下游没带档位时不注入**（客户端
///     原值原样透传，不替它决定）；
///   · `map` 为空 —— 用 `fixed`（旧版单值绑定，无条件覆盖客户端，行为不变）。
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ReasoningBinding {
    /// 固定档位（旧形态）：无论下游请求什么档位都覆盖成它。
    pub fixed: Option<String>,
    /// 下游 → 上游 档位映射（新形态）；非空时优先于 `fixed`。
    pub map: Vec<ReasoningPair>,
}

impl ReasoningBinding {
    pub fn is_empty(&self) -> bool {
        self.fixed.is_none() && self.map.is_empty()
    }

    /// 解析本次实际要注入的上游档位（`None` = 不注入，发送体保持原样）。
    ///
    /// `client_level` 是**清理之前**从客户端请求体里读出的档位（见
    /// [`read_client_level`]）。映射形态下它是查表的键；固定形态下它被忽略 ——
    /// 固定绑定的语义就是「无条件覆盖」，旧行为逐字保留。
    pub fn resolve(&self, client_level: Option<&str>) -> Option<String> {
        if !self.map.is_empty() {
            let client = client_level?.trim();
            if client.is_empty() {
                return None;
            }
            return self
                .map
                .iter()
                .find(|pair| pair.from.eq_ignore_ascii_case(client))
                .map(|pair| pair.to.clone());
        }
        self.fixed.clone()
    }

    /// 从原始请求体解析要注入的上游档位。
    ///
    /// 映射形态先按官方冲突归一（思考开关与档位冲突时移除冲突档位）再取客户端档位：
    /// 例如 `thinking.type = disabled` + `reasoning_effort = max` 应视为未指定档位，
    /// 不能借映射把已关闭的思考重新打开。固定形态保持无条件覆盖，不读请求体。
    pub fn resolve_for_body(&self, body: &Value) -> Option<String> {
        if self.map.is_empty() {
            return self.fixed.clone();
        }
        let normalized = normalize_conflicting_thinking_effort(body).map(|(value, _)| value);
        let level = read_client_level(normalized.as_ref().unwrap_or(body));
        self.resolve(level.as_deref())
    }
}

/// 写侧严格校验 `reasoningMap`：数组形态 `[{from, to}]`，两端都必须非空且
/// ≤32 字符，`from` 不可重复（忽略大小写）。
///
/// 与读侧 [`pairs_from`] 的分工：读侧宽容（旧配置、手改配置不炸），写侧严格
/// （非法项报错，不留一条读回来会被丢弃的脏数据）。`None` / `null` / 空数组
/// 都返回空表。
pub fn validate_pairs(value: Option<&Value>) -> Result<Vec<ReasoningPair>, String> {
    let items = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items.as_slice(),
        Some(_) => return Err("reasoningMap 必须是数组".to_string()),
    };
    let mut pairs: Vec<ReasoningPair> = Vec::new();
    for (position, item) in items.iter().enumerate() {
        let Some(object) = item.as_object() else {
            return Err(format!("reasoningMap 第 {} 项必须是对象", position + 1));
        };
        let read = |key: &str| -> Result<String, String> {
            let text = object.get(key).and_then(Value::as_str).map(str::trim).unwrap_or("");
            if text.is_empty() {
                return Err(format!("reasoningMap 第 {} 项缺少 {key}", position + 1));
            }
            if text.chars().count() > REASONING_MAX_CHARS {
                return Err(format!(
                    "reasoningMap 第 {} 项的 {key} 过长（最多 {REASONING_MAX_CHARS} 个字符）",
                    position + 1
                ));
            }
            Ok(text.to_string())
        };
        let from = read("from")?;
        let to = read("to")?;
        if pairs.iter().any(|pair| pair.from.eq_ignore_ascii_case(&from)) {
            return Err(format!("reasoningMap 中下游档位「{from}」重复"));
        }
        pairs.push(ReasoningPair { from, to });
    }
    Ok(pairs)
}

/// 读取 JSON 里的档位映射表（`reasoningMap`）：数组形态 `[{from, to}]`。
///
/// 读侧一律宽容（旧配置没有这个键、手改配置写坏了都走这里）：非数组、非对象、
/// 空串、超长的项一律丢弃；`from` 重复（忽略大小写）时保留第一条 —— 写侧
/// （`api::model_manage::add_mapping`）会先拦下重复并给 400，这里是兜底。
pub fn pairs_from(value: Option<&Value>) -> Vec<ReasoningPair> {
    let mut pairs: Vec<ReasoningPair> = Vec::new();
    for item in value.and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        let Some(object) = item.as_object() else { continue };
        let from = object.get("from").and_then(Value::as_str).and_then(normalize);
        let to = object.get("to").and_then(Value::as_str).and_then(normalize);
        let (Some(from), Some(to)) = (from, to) else { continue };
        if pairs.iter().any(|pair| pair.from.eq_ignore_ascii_case(&from)) {
            continue;
        }
        pairs.push(ReasoningPair { from, to });
    }
    pairs
}

/// 档位映射表 → JSON 数组（`[{from, to}]`，保持用户录入顺序）。
pub fn pairs_to_value(pairs: &[ReasoningPair]) -> Value {
    Value::Array(
        pairs
            .iter()
            .map(|pair| serde_json::json!({ "from": pair.from, "to": pair.to }))
            .collect(),
    )
}

/// 思考等级的通用候选表（**照抄 OmniProxy 的 `GENERIC_REASONING_LEVELS`**）。
///
/// 那一份的用途是「models.dev 未精确匹配时的兜底候选 + 对话调试台选择器的
/// 全部可选值」；本项目不引入 models.dev 那半边，只用这张列表当作
/// 「手动绑定的可选项」—— 所以它是这份数据的**事实来源**，界面的下拉从这里取
///（`catalog::manage_view` 把它作为 `reasoningLevels` 一并发给前端，
/// 前端不自己抄一份，避免两处漂移）。
///
/// 顺序有意义（由弱到强，`off` 在最前）：界面上就按这个顺序铺选项。
/// 值本身是上游约定的字符串，**不要**改写大小写或翻译。
pub const REASONING_LEVELS: &[&str] =
    &["off", "none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// 通用表里**可以翻译给上游**的正向档位（由弱到强，不含 `off` / `none`）。
///
/// 它由 [`REASONING_LEVELS`] 去掉「关闭思考」两档得到，是 [`effort_rank`] 的
/// 事实来源：**只有**这里的值会被注入上游（理由见模块头第 1、2 条）。
/// 数组顺序 = 强弱顺序，`effort_rank` 直接拿它当下标用。
const EFFORT_LEVELS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];

/// 等级字符串的长度上限（自定义等级也走这里）。
///
/// 32 个字符足够放下任何上游的档位名（`minimal-thinking-budget` 之类），
/// 而这个值会落进 config.json 并（将来）原样发给上游 ——
/// 允许无限长只是给配置里留一个能被拿来塞脏数据的位置。
const REASONING_MAX_CHARS: usize = 32;

/// 归一化一个思考等级：去首尾空白 → 过长或空串返回 None（= 不覆盖）。
///
/// **不校验是否在 [`REASONING_LEVELS`] 里**：界面提供「自定义等级」入口，
/// OmniProxy 同样允许表外的值（它把上游模型记忆过的自定义等级并进候选）。
/// 在这里按白名单挡掉会让那条路直接失效（值存不下来、也显示不出来）；
/// 而「表外的值不参与转发」这条**另有闸门**（[`effort_rank`] 返回 None，
/// 见模块头第 2 条），两道闸分工不同：这里管「能不能存」，那里管「能不能发」。
///
/// 过长的值返回 `None` 而不是报错：本函数是**读侧**的容错入口（旧配置、手改的
/// 配置文件都会经过它），读侧一律宽容（与 `api_keys` 那条硬不变量同一取舍）。
/// 写入侧（`api::model_manage::add_mapping`）会先拦下超长值并给 400。
pub fn normalize(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > REASONING_MAX_CHARS {
        return None;
    }
    Some(trimmed.to_string())
}

/// 该等级是不是通用表里的「关闭思考」两档（`off` / `none`）。
///
/// 这两档在本项目**一律不注入任何上游**（理由见模块头第 1 条：Qoder 关思考会
/// 让 Qwen3.8 异常，CatPaw 没有这一档）。调用方（`upstream::payload` 的注入点）
/// 用它把「关闭思考」与「表外值」分开措辞 —— 两者都不注入，但用户看到的原因
/// 完全不同，日志里含糊过去就等于没说。
///
/// 忽略大小写（用户在自定义输入框里写 `OFF` 显然也是这个意思）。
pub fn is_thinking_off(level: &str) -> bool {
    let trimmed = level.trim();
    trimmed.eq_ignore_ascii_case("off") || trimmed.eq_ignore_ascii_case("none")
}

/// 正向档位 → 序号（0 = 最弱，5 = 最强）。`off` / `none` / 表外值一律返回 None。
///
/// 返回 None 的含义是「**这个值不该被注入上游**」，不是「这个值不合法」——
/// 表外值合法地存在于配置与界面里（见 [`normalize`]），只是没有可翻译的目标。
///
/// 两个消费方：`upstream::payload` 用它做注入前的闸门；`catpaw::models` 用它把
/// 6 档折成上游那 3 档（`rank / 2`）。**不要**在这里做任何「按家归一」——
/// 每家能收什么由各家的适配器回答（`ProviderAdapter::reasoning_patch`）。
///
/// 忽略大小写（与 [`is_thinking_off`] 同口径）。
pub fn effort_rank(level: &str) -> Option<usize> {
    let trimmed = level.trim();
    if trimmed.is_empty() {
        return None;
    }
    EFFORT_LEVELS
        .iter()
        .position(|known| trimmed.eq_ignore_ascii_case(known))
}

/// 仅清理请求级思考控制；消息里的思考内容、工具参数与输出格式必须保留。
/// 适配器确认支持绑定之前，只能对用于翻译的副本调用。
pub fn clear_reasoning_controls(body: &mut Value) {
    let Some(object) = body.as_object_mut() else {
        return;
    };
    for key in [
        "reasoning_effort", "reasoningEffort", "effort", "reasoning", "thinking",
        "enable_thinking", "thinking_budget", "chat_mode",
    ] {
        object.remove(key);
    }
    let empty_output_config = object
        .get_mut("output_config")
        .and_then(Value::as_object_mut)
        .is_some_and(|config| {
            config.remove("effort");
            config.is_empty()
        });
    if empty_output_config {
        object.remove("output_config");
    }
    let empty_extra_body = object
        .get_mut("extra_body")
        .and_then(Value::as_object_mut)
        .is_some_and(|extra| {
            for key in ["reasoning_effort", "reasoningEffort", "reasoning", "thinking", "enable_thinking", "thinking_budget"] {
                extra.remove(key);
            }
            extra.is_empty()
        });
    if empty_extra_body {
        object.remove("extra_body");
    }
}

/// 从**下游请求体**里读客户端显式指定的思考等级（请求日志「下游等级」的展示
/// 读取器；`None` = 请求体里没有可显示的档位）。
///
/// ── 取值链是两家的**并集**，按优先级排列 ─────────────────────
/// `reasoning_effort` → `reasoningEffort` → `effort`（CatPaw 的三键）→
/// `reasoning`（Qoder 的键；对象形态取 `effort` 子键 —— responses API 的
/// `reasoning: {"effort": …}` 也是这个形状）→ `thinking`（Qoder 的键）。
/// 值必须是字符串才算档位：布尔（开/关思考）、anthropic 式的 thinking 对象
/// 都没有「档位字符串」可显示，跳过。
///
/// ── 为什么它只服务显示、不参与转发 ──────────────────────────
/// 见模块头最后一条。两家的真实取值链细节不同（CatPaw 三键、Qoder 三键、
/// 到第一个存在的键为止），并集链只是「展示上尽量认出客户端写了什么」的
/// 尽力而为；转发行为的唯一事实来源永远是各家 resolver。归一复用
/// [`normalize`]（trim、非空、≤32 字符）：与映射绑定同一条规矩，超长的
/// 自定义值同样不显示。
pub fn read_client_level(body: &Value) -> Option<String> {
    for key in ["reasoning_effort", "reasoningEffort", "effort", "reasoning", "thinking"] {
        match body.get(key) {
            Some(Value::String(text)) => return normalize(text),
            // responses API 的对象形态：reasoning: { effort: "high" }
            // 对象里没有字符串 effort 时继续试后面的键
            Some(Value::Object(object)) if key == "reasoning" => {
                if let Some(Value::String(effort)) = object.get("effort") {
                    if let Some(level) = normalize(effort) {
                        return Some(level);
                    }
                }
            }
            // null / 布尔 / 数字 / 其它对象不构成「档位」，继续后面的键
            _ => {}
        }
    }
    None
}

fn parse_thinking_switch_object(obj: &serde_json::Map<String, Value>) -> Option<bool> {
    if let Some(kind) = obj
        .get("thinking")
        .filter(|value| !value.is_null())
        .and_then(|value| value.get("type"))
        .and_then(Value::as_str)
    {
        let trimmed = kind.trim();
        if trimmed.eq_ignore_ascii_case("enabled") {
            return Some(true);
        }
        if trimmed.eq_ignore_ascii_case("disabled") {
            return Some(false);
        }
    }
    obj.get("enable_thinking").and_then(Value::as_bool)
}

fn read_conflict_switch(root: &serde_json::Map<String, Value>) -> Option<bool> {
    root.get("extra_body")
        .and_then(Value::as_object)
        .and_then(parse_thinking_switch_object)
        .or_else(|| parse_thinking_switch_object(root))
}

fn is_conflicting_effort_str(raw: &Value, thinking_enabled: bool) -> bool {
    let Some(level) = raw.as_str() else {
        return false;
    };
    let off = is_thinking_off(level);
    (!thinking_enabled && !off) || (thinking_enabled && off)
}

fn scope_has_conflicting_effort(
    scope: &serde_json::Map<String, Value>,
    thinking_enabled: bool,
) -> bool {
    if ["reasoning_effort", "reasoningEffort"]
        .iter()
        .any(|key| scope.get(*key).is_some_and(|v| is_conflicting_effort_str(v, thinking_enabled)))
    {
        return true;
    }
    match scope.get("reasoning") {
        Some(value @ Value::String(_)) => is_conflicting_effort_str(value, thinking_enabled),
        Some(Value::Object(obj)) => obj
            .get("effort")
            .is_some_and(|v| is_conflicting_effort_str(v, thinking_enabled)),
        _ => false,
    }
}

fn clean_scope_conflicting_effort(
    scope: &mut serde_json::Map<String, Value>,
    thinking_enabled: bool,
) {
    for key in ["reasoning_effort", "reasoningEffort"] {
        if scope
            .get(key)
            .is_some_and(|v| is_conflicting_effort_str(v, thinking_enabled))
        {
            scope.remove(key);
        }
    }
    let remove_reasoning = match scope.get_mut("reasoning") {
        Some(value @ Value::String(_)) => is_conflicting_effort_str(value, thinking_enabled),
        Some(Value::Object(obj)) => {
            if obj
                .get("effort")
                .is_some_and(|v| is_conflicting_effort_str(v, thinking_enabled))
            {
                obj.remove("effort");
            }
            obj.is_empty()
        }
        _ => false,
    };
    if remove_reasoning {
        scope.remove("reasoning");
    }
}

/// 归一化客户端同时传入的冲突「思考开关 (`thinking.type` / `enable_thinking`)」与「思考档位 (`reasoning_effort` / `reasoningEffort` / `reasoning` / `reasoning.effort`)」。
///
/// 部分客户端（如 WorkBuddy）切换思考开关时会保留默认的 `reasoning_effort` 等字段，
/// 导致同时发出关闭开关（`thinking: { type: "disabled" }` / `enable_thinking: false`）与正向档位（`high`），
/// 或开启开关（`thinking: { type: "enabled" }` / `enable_thinking: true`）与关闭档位（`off` / `none`）。
/// 小浣熊等插件会对这类冲突组合直接返回 400 并触发网关换号降级（issue #928）。
///
/// 策略：以显式开关（`extra_body` 优先，其次顶层；先 `thinking.type` 再 `enable_thinking`）为准，
/// 忽略大小写并移除顶层与 `extra_body` 中与之语义冲突的思考档位；清理后若 `reasoning` 或 `extra_body`
/// 变成空对象则一并移除。无冲突时返回 `None`（零拷贝）。
pub fn normalize_conflicting_thinking_effort(body: &Value) -> Option<(Value, &'static str)> {
    let object = body.as_object()?;
    let thinking_enabled = read_conflict_switch(object)?;
    let has_conflict = scope_has_conflicting_effort(object, thinking_enabled)
        || object
            .get("extra_body")
            .and_then(Value::as_object)
            .is_some_and(|extra| scope_has_conflicting_effort(extra, thinking_enabled));
    if !has_conflict {
        return None;
    }
    let reason = if thinking_enabled {
        "开启思考与关闭档位冲突，已移除冲突的思考档位"
    } else {
        "关闭思考与非关闭档位冲突，已移除冲突的思考档位"
    };
    let mut next = body.clone();
    let next_obj = next.as_object_mut()?;
    clean_scope_conflicting_effort(next_obj, thinking_enabled);
    let remove_extra = next_obj
        .get_mut("extra_body")
        .and_then(Value::as_object_mut)
        .is_some_and(|extra| {
            clean_scope_conflicting_effort(extra, thinking_enabled);
            extra.is_empty()
        });
    if remove_extra {
        next_obj.remove("extra_body");
    }
    Some((next, reason))
}

#[cfg(test)]
mod conflict_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn disabled_thinking_drops_non_off_effort() {
        let body = json!({
            "model": "deepseek-v4.1-flash",
            "thinking": { "type": "disabled" },
            "reasoning_effort": "high"
        });
        let (normalized, _) = normalize_conflicting_thinking_effort(&body).expect("should normalize");
        assert_eq!(
            normalized,
            json!({
                "model": "deepseek-v4.1-flash",
                "thinking": { "type": "disabled" }
            })
        );
    }

    #[test]
    fn extra_body_thinking_and_camel_case_effort_conflict_is_cleaned() {
        let body = json!({
            "reasoningEffort": "max",
            "extra_body": {
                "thinking": { "type": "disabled" },
                "reasoning_effort": "low",
                "keep": true
            }
        });
        let (normalized, _) = normalize_conflicting_thinking_effort(&body).expect("should normalize");
        assert_eq!(
            normalized,
            json!({
                "extra_body": {
                    "thinking": { "type": "disabled" },
                    "keep": true
                }
            })
        );
    }

    #[test]
    fn enabled_thinking_drops_off_or_none_effort() {
        for level in ["off", "none", "OFF"] {
            let body = json!({
                "thinking": { "type": "enabled" },
                "reasoning_effort": level
            });
            let (normalized, _) = normalize_conflicting_thinking_effort(&body).expect("should normalize");
            assert_eq!(normalized, json!({ "thinking": { "type": "enabled" } }));
        }
    }

    #[test]
    fn enable_thinking_bool_and_case_variants_conflict_are_cleaned() {
        let disabled_bool = json!({
            "enable_thinking": false,
            "reasoning_effort": "HIGH",
            "reasoning": { "effort": "medium" }
        });
        let (normalized, _) =
            normalize_conflicting_thinking_effort(&disabled_bool).expect("should normalize");
        assert_eq!(normalized, json!({ "enable_thinking": false }));

        let enabled_bool = json!({
            "extra_body": { "enable_thinking": true },
            "reasoning": { "effort": "None", "summary": "concise" }
        });
        let (normalized, _) =
            normalize_conflicting_thinking_effort(&enabled_bool).expect("should normalize");
        assert_eq!(
            normalized,
            json!({
                "extra_body": { "enable_thinking": true },
                "reasoning": { "summary": "concise" }
            })
        );

        let mixed_case = json!({
            "thinking": { "type": " Disabled " },
            "reasoning": "High"
        });
        let (normalized, _) =
            normalize_conflicting_thinking_effort(&mixed_case).expect("should normalize");
        assert_eq!(normalized, json!({ "thinking": { "type": " Disabled " } }));

        let enabled_case = json!({
            "thinking": { "type": "ENABLED" },
            "reasoning": { "effort": "off" }
        });
        let (normalized, _) =
            normalize_conflicting_thinking_effort(&enabled_case).expect("should normalize");
        assert_eq!(normalized, json!({ "thinking": { "type": "ENABLED" } }));
    }

    #[test]
    fn empty_extra_body_and_reasoning_shells_are_removed_after_cleanup() {
        let body = json!({
            "enable_thinking": false,
            "extra_body": {
                "reasoning_effort": "high",
                "reasoning": { "effort": "low" }
            }
        });
        let (normalized, _) = normalize_conflicting_thinking_effort(&body).expect("should normalize");
        assert_eq!(normalized, json!({ "enable_thinking": false }));
    }

    #[test]
    fn consistent_or_single_sided_params_are_untouched() {
        for body in [
            json!({ "thinking": { "type": "disabled" }, "reasoning_effort": "off" }),
            json!({ "thinking": { "type": "enabled" }, "reasoning_effort": "max" }),
            json!({ "enable_thinking": false, "reasoning": { "effort": "off" } }),
            json!({ "enable_thinking": true, "reasoning": { "effort": "high" } }),
            json!({ "thinking": { "type": "disabled" } }),
            json!({ "enable_thinking": false }),
            json!({ "reasoning_effort": "high" }),
            json!({ "model": "deepseek-v4.1-flash" }),
        ] {
            assert!(normalize_conflicting_thinking_effort(&body).is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pair(from: &str, to: &str) -> ReasoningPair {
        ReasoningPair { from: from.to_string(), to: to.to_string() }
    }

    #[test]
    fn fixed_binding_overrides_regardless_of_client_level() {
        let binding = ReasoningBinding { fixed: Some("high".to_string()), map: Vec::new() };
        assert_eq!(binding.resolve(None).as_deref(), Some("high"));
        assert_eq!(binding.resolve(Some("max")).as_deref(), Some("high"));
    }

    #[test]
    fn map_binding_only_rewrites_matched_levels_and_passes_through_the_rest() {
        let binding = ReasoningBinding {
            fixed: None,
            map: vec![pair("max", "extra_high"), pair("high", "high")],
        };
        assert_eq!(binding.resolve(Some("max")).as_deref(), Some("extra_high"));
        assert_eq!(binding.resolve(Some("HIGH")).as_deref(), Some("high"));
        // 未命中：不注入（发送体保持客户端原值）
        assert_eq!(binding.resolve(Some("minimal")), None);
        // 客户端没带档位：不注入，跟随上游默认
        assert_eq!(binding.resolve(None), None);
    }

    #[test]
    fn map_binding_wins_over_fixed_when_both_present() {
        let binding = ReasoningBinding {
            fixed: Some("low".to_string()),
            map: vec![pair("max", "extra_high")],
        };
        assert_eq!(binding.resolve(Some("max")).as_deref(), Some("extra_high"));
        assert_eq!(binding.resolve(Some("medium")), None);
    }

    #[test]
    fn resolve_for_body_uses_official_conflict_normalization_before_mapping() {
        let binding = ReasoningBinding {
            fixed: None,
            map: vec![pair("max", "extra_high"), pair("high", "xhigh")],
        };
        // 关闭思考 + 正向档位是冲突组合：官方归一移除档位后不再命中映射
        let conflict = json!({
            "thinking": { "type": "disabled" },
            "reasoning_effort": "max"
        });
        assert_eq!(binding.resolve_for_body(&conflict), None);
        // 一致组合按映射改写
        let consistent = json!({
            "thinking": { "type": "enabled" },
            "reasoning_effort": "max"
        });
        assert_eq!(binding.resolve_for_body(&consistent).as_deref(), Some("extra_high"));
        // 固定档位仍无条件覆盖冲突请求
        let fixed = ReasoningBinding { fixed: Some("low".to_string()), map: Vec::new() };
        assert_eq!(fixed.resolve_for_body(&conflict).as_deref(), Some("low"));
    }

    #[test]
    fn pairs_from_tolerates_dirty_data_and_dedupes_from() {
        let value = json!([
            { "from": "max", "to": "extra_high" },
            { "from": "MAX", "to": "high" },
            { "from": "", "to": "high" },
            { "from": "high" },
            "junk"
        ]);
        let pairs = pairs_from(Some(&value));
        assert_eq!(pairs, vec![pair("max", "extra_high")]);
    }

    #[test]
    fn validate_pairs_rejects_duplicates_and_empty_sides() {
        assert!(validate_pairs(Some(&json!([{ "from": "max", "to": "high" }]))).is_ok());
        assert!(validate_pairs(Some(&json!([{ "from": "max", "to": "" }]))).is_err());
        assert!(validate_pairs(Some(&json!([
            { "from": "max", "to": "high" },
            { "from": "Max", "to": "low" }
        ])))
        .is_err());
        assert!(validate_pairs(None).unwrap().is_empty());
    }
}
