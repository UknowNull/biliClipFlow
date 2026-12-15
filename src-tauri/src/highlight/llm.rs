//! 文本大模型：OpenAI 兼容接口，结构化 JSON 输出，按话题切分与证据校验。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::settings::LlmSettings;
use super::signals::Profile;

/// 大模型从一段转写里切出的一个话题切片
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopicClip {
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub end: f64,
    #[serde(default)]
    pub titles: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, alias = "cover_text")]
    pub cover_text: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub scores: TopicScores,
}

/// 大模型给的分项评分（1~10）
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopicScores {
    #[serde(default)]
    pub funny: f64,
    #[serde(default)]
    pub complete: f64,
    #[serde(default)]
    pub streamer: f64,
    #[serde(default)]
    pub standalone: f64,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestResult {
    pub ok: bool,
    pub mode: String,
    pub latency_ms: u64,
    pub message: String,
}

fn is_local(base_url: &str) -> bool {
    url::Url::parse(base_url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
        .map(|h| h == "localhost" || h == "127.0.0.1" || h == "::1" || h == "[::1]")
        .unwrap_or(false)
}

fn client(settings: &LlmSettings) -> Result<Client, String> {
    // 必须带 User-Agent：部分 API 网关（如 api.site）对空 UA 的请求直接返回 502，
    // 而 reqwest 默认不发 UA，表现为「配置正确但请求总是失败」。
    let mut builder = Client::builder()
        .timeout(Duration::from_secs(settings.timeout_secs))
        .user_agent(concat!("bili-clip-flow/", env!("CARGO_PKG_VERSION")));
    if is_local(&settings.base_url) {
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| e.to_string())
}

fn request(client: &Client, settings: &LlmSettings, path: &str) -> reqwest::RequestBuilder {
    let url = format!("{}/{}", settings.base_url.trim_end_matches('/'), path);
    let mut req = if path == "models" { client.get(url) } else { client.post(url) };
    if !settings.api_key.is_empty() {
        req = req.bearer_auth(&settings.api_key);
    }
    req
}

const NOT_JSON: &str = "模型输出不是合法 JSON: ";

/// 找出文本中所有顶层的完整 JSON 对象（跳过字符串内的括号）
fn json_objects(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let (mut depth, mut start, mut in_str, mut escaped) = (0usize, None, false, false);
    for (i, ch) in text.char_indices() {
        if in_str {
            match (escaped, ch) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_str = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' if depth > 0 => in_str = true,
            '{' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if let Some(v) = start.and_then(|st| serde_json::from_str::<Value>(&text[st..=i]).ok()) {
                        out.push(v);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// 解析模型输出：优先整体解析，否则取第一个不是 JSON Schema 本身的对象（模型有时会先复述 schema）；
/// 都失败时做一次「截断抢救」——输出被 max_tokens 截断时丢的通常只是尾部条目，补全括号/引号把前面的救回来
fn parse_content(content: &str) -> Option<Value> {
    let trimmed = content.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if !looks_like_schema(&v) {
            return Some(v);
        }
    }
    if let Some(v) = json_objects(trimmed).into_iter().find(|v| !looks_like_schema(v)) {
        return Some(v);
    }
    salvage_truncated(trimmed)
}

/// 截断 JSON 抢救：截断通常只丢尾部条目。在最后一个「不在字符串内的逗号/闭合括号」处截掉半截的
/// 尾部键值对，再闭合未配对的括号重新解析；解析不出完整 JSON 就放弃，绝不硬造内容。
/// 借鉴竞品实测：直接判失败会白扔一次调用，前面的条目其实写完了。
fn salvage_truncated(trimmed: &str) -> Option<Value> {
    let mut in_str = false;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut cut = 0usize;
    for (i, ch) in trimmed.char_indices() {
        if in_str {
            match (escaped, ch) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_str = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' | '[' => depth += 1,
            // 闭合括号与逗号都是安全切点；冒号可能是没写完的裸键，不作为切点
            '}' | ']' | ',' => {
                if ch == '}' || ch == ']' {
                    depth = depth.saturating_sub(1);
                }
                cut = i + ch.len_utf8();
            }
            _ => {}
        }
    }
    if cut == 0 || depth == 0 {
        return None; // 没有未闭合结构，说明问题不是截断
    }
    let fixed = trimmed[..cut].trim_end_matches(',');
    // 重扫一遍闭合括号（跳过字符串内；此时 cut 之后的部分已丢掉，不可能再有未闭合字符串）
    let (mut s2, mut esc2, mut stack) = (false, false, Vec::new());
    for ch in fixed.chars() {
        if s2 {
            match (esc2, ch) {
                (true, _) => esc2 = false,
                (false, '\\') => esc2 = true,
                (false, '"') => s2 = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => s2 = true,
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => { stack.pop(); }
            _ => {}
        }
    }
    let mut cand = String::from(fixed);
    for open in stack.into_iter().rev() {
        cand.push(open);
    }
    if let Ok(v) = serde_json::from_str::<Value>(&cand) {
        if !looks_like_schema(&v) {
            return Some(v);
        }
    }
    None
}


fn looks_like_schema(v: &Value) -> bool {
    v.get("properties").is_some() && v.get("type").and_then(|t| t.as_str()) == Some("object")
}

/// 调用一次 chat completions，按 `mode` 约束输出，返回解析后的 JSON。限流与服务端错误按 Retry-After 或递增间隔退避重试。
/// 所有模式都把 schema 写进系统提示词：部分网关会忽略 response_format，只靠参数约束不可靠。
pub async fn chat_json(settings: &LlmSettings, mode: &str, system: &str, user: &str, schema: &Value) -> Result<Value, String> {
    chat_json_inner(settings, mode, system, user, schema, true).await
}

/// 同 `chat_json`，但输出被长度上限截断时不直接报错：抢救出已写完的条目，返回 `(结果, 是否截断)`
pub async fn chat_json_partial(settings: &LlmSettings, mode: &str, system: &str, user: &str, schema: &Value) -> Result<(Value, bool), String> {
    chat_json_core(settings, mode, system, user, schema, true, true).await
}

async fn chat_json_inner(settings: &LlmSettings, mode: &str, system: &str, user: &str, schema: &Value, schema_hint: bool) -> Result<Value, String> {
    chat_json_core(settings, mode, system, user, schema, schema_hint, false).await.map(|(v, _)| v)
}

/// 限流与服务端错误的最多尝试次数
const MAX_ATTEMPTS: u32 = 5;
/// 连接失败、超时最多尝试次数：单次就可能等满 timeout_secs，不宜多试
const MAX_NETWORK_ATTEMPTS: u32 = 3;
/// 服务端给的 Retry-After 上限，避免一次等太久
const MAX_RETRY_AFTER_SECS: u64 = 60;

/// 第 attempt 次失败后的等待时长：优先服从服务端的 Retry-After，否则 2/8/18/32 秒递增
fn backoff(attempt: u32, retry_after: Option<u64>) -> Duration {
    match retry_after {
        Some(secs) => Duration::from_secs(secs.clamp(1, MAX_RETRY_AFTER_SECS)),
        None => Duration::from_secs(2 * (attempt as u64 + 1).pow(2)),
    }
}

/// 累计用量：[调用次数, 输入, 其中命中缓存的输入, 输出, 其中思考]。
/// 进程内全局累加，切片任务按开始与结束的差值记日志；同时跑多个任务时差值会混在一起
static USAGE: [AtomicU64; 5] = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];

pub fn usage_snapshot() -> [u64; 5] {
    std::array::from_fn(|i| USAGE[i].load(Ordering::Relaxed))
}

/// 两次快照之差，写日志用
pub fn usage_since(start: &[u64; 5]) -> String {
    let d: [u64; 5] = std::array::from_fn(|i| USAGE[i].load(Ordering::Relaxed).saturating_sub(start[i]));
    format!("llm_calls={} prompt_tokens={} cached_tokens={} completion_tokens={} reasoning_tokens={}", d[0], d[1], d[2], d[3], d[4])
}

fn record_usage(data: &Value) {
    let u = &data["usage"];
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    // DeepSeek 用 prompt_cache_hit_tokens，OpenAI 兼容网关多用 prompt_tokens_details.cached_tokens
    let cached = u["prompt_cache_hit_tokens"].as_u64().unwrap_or_else(|| n(&u["prompt_tokens_details"]["cached_tokens"]));
    for (i, v) in [1, n(&u["prompt_tokens"]), cached, n(&u["completion_tokens"]), n(&u["completion_tokens_details"]["reasoning_tokens"])].into_iter().enumerate() {
        USAGE[i].fetch_add(v, Ordering::Relaxed);
    }
}

/// 截断时附上用量，区分「思考吃掉额度」与「输出本身太长」
fn usage_note(data: &Value) -> String {
    let usage = &data["usage"];
    let Some(out) = usage["completion_tokens"].as_u64() else { return String::new() };
    match usage["completion_tokens_details"]["reasoning_tokens"].as_u64() {
        Some(r) => format!("（输出 {} tokens，其中思考 {}）", out, r),
        None => format!("（输出 {} tokens）", out),
    }
}

async fn chat_json_core(
    settings: &LlmSettings,
    mode: &str,
    system: &str,
    user: &str,
    schema: &Value,
    schema_hint: bool,
    allow_truncated: bool,
) -> Result<(Value, bool), String> {
    let client = client(settings)?;
    let mut system = system.to_string();
    let mut body = json!({
        "model": settings.model,
        "temperature": settings.temperature,
        // 推理类模型会把思考过程计入输出长度，上限过小会截断 JSON
        "max_tokens": 16384,
    });
    // "off" 是旧写法：部分网关（api.site 等）收到它会直接 400，
    // 统一映射成 "none"（OpenAI 与多数中转网关都接受）。
    let effort = match settings.reasoning_effort.trim() {
        "off" => "none",
        other => other,
    };
    if !effort.is_empty() {
        body["reasoning_effort"] = json!(effort);
    }
    match mode {
        "json_schema" => {
            body["response_format"] = json!({"type": "json_schema", "json_schema": {"name": "result", "schema": schema}});
        }
        "json_object" => {
            body["response_format"] = json!({"type": "json_object"});
        }
        _ => {}
    }
    if schema_hint {
        system.push_str(&format!(
            "\n只输出一个 JSON 对象，不要输出其他文字。按下面的 JSON Schema 填入实际内容，不要输出 Schema 本身：\n{}",
            schema
        ));
    }
    body["messages"] = if settings.merge_system {
        json!([{"role": "user", "content": format!("{}\n\n{}", system, user)}])
    } else {
        json!([{"role": "system", "content": system}, {"role": "user", "content": user}])
    };
    let mut last_err = String::new();
    let mut wait = Duration::ZERO;
    let mut network_failures = 0;
    // 降档重试前先把截断的结果救下来：降档请求被网关拒绝或再次失败时用它兜底
    let mut fallback: Option<Value> = None;
    for attempt in 0..MAX_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(wait).await;
        }
        let resp = match request(&client, settings, "chat/completions").json(&body).send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("请求失败: {}", e);
                network_failures += 1;
                if network_failures >= MAX_NETWORK_ATTEMPTS {
                    break;
                }
                wait = backoff(attempt, None);
                continue;
            }
        };
        let status = resp.status();
        let retry_after = resp.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
        let text = resp.text().await.unwrap_or_default();
        if status.as_u16() == 429 || status.is_server_error() {
            last_err = format!("HTTP {}: {}", status, truncate(&text, 200));
            wait = backoff(attempt, retry_after);
            continue;
        }
        if !status.is_success() {
            if let Some(v) = fallback {
                return Ok((v, true));
            }
            return Err(format!("HTTP {}: {}", status, truncate(&text, 300)));
        }
        let data: Value = serde_json::from_str(&text)
            .map_err(|_| format!("响应不是 JSON: {}", truncate(&text, 200)))?;
        record_usage(&data);
        let content = data["choices"][0]["message"]["content"].as_str().unwrap_or("");
        // 输出达到长度上限（实测 deepseek-v4.1-flash 未设档位时整块转写常想满 16384 tokens，
        // 内容为空或只写了半截）：未指定低档位时降到 low 再试一次，实测同一块转写能正常出结果；
        // 已是低档位仍截断的，才走下面的截断抢救
        let hit_limit = data["choices"][0]["finish_reason"].as_str() == Some("length");
        if hit_limit && !matches!(body["reasoning_effort"].as_str(), Some("low" | "none" | "minimal")) && attempt + 1 < MAX_ATTEMPTS {
            last_err = format!("模型输出达到长度上限{}", usage_note(&data));
            if allow_truncated && fallback.is_none() {
                fallback = parse_content(content);
            }
            body["reasoning_effort"] = json!("low");
            wait = Duration::ZERO;
            continue;
        }
        if let Some(err) = diagnose_empty_output(&data) {
            // 被长度上限截断但已有内容：截断通常只丢尾部条目，允许时把写完的部分救回来
            let truncated = data["choices"][0]["finish_reason"].as_str() == Some("length");
            if allow_truncated && truncated && !content.trim().is_empty() {
                if let Some(v) = parse_content(content) {
                    return Ok((v, true));
                }
            }
            if let Some(v) = fallback {
                return Ok((v, true));
            }
            return Err(format!("{}{}", err, usage_note(&data)));
        }
        if let Some(v) = parse_content(content) {
            return Ok((v, false));
        }
        if let Some(v) = fallback {
            return Ok((v, true));
        }
        return Err(format!("{}{}", NOT_JSON, truncate(content, 200)));
    }
    match fallback {
        Some(v) => Ok((v, true)),
        None => Err(last_err),
    }
}

/// 判断这次响应是不是「模型没给出可用内容」，返回明确的失败原因。
///
/// 推理模型（如 glm-5.3-flash）把思考写进 reasoning_content，思考同样计入
/// max_tokens；额度被思考吃光时 content 是空字符串。这种情况若笼统报
/// 「被截断」会让人误以为是 JSON 太长，实际是模型类型不合适。
fn diagnose_empty_output(data: &Value) -> Option<String> {
    let choice = &data["choices"][0];
    let message = &choice["message"];
    let content = message["content"].as_str().unwrap_or("");
    let reasoning = message["reasoning_content"].as_str().unwrap_or("");
    let finish = choice["finish_reason"].as_str().unwrap_or("");

    if content.trim().is_empty() && !reasoning.trim().is_empty() {
        return Some(
            "模型把输出额度都用在思考上，没有返回实际内容。\
             该模型是推理模型，请换用非推理模型，或显著提高输出长度上限"
                .to_string(),
        );
    }
    if finish == "length" {
        return Some("模型输出被截断（达到输出长度上限）".to_string());
    }
    None
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// 测试连接。自动检测时，用不提及 JSON 的请求探测服务端是否真正执行结构化约束：
/// 只有约束生效时才会返回 JSON；都不生效则退回「仅提示词」（schema 写在提示词里，解析时容错）。
/// 手动指定档位时只检查连通性与 JSON 解析。
pub async fn test_connection(settings: &LlmSettings) -> TestResult {
    if !settings.is_configured() {
        return TestResult { message: "请先填写接口地址和模型名".into(), ..Default::default() };
    }
    let schema = json!({"type": "object", "properties": {"greeting": {"type": "string"}}, "required": ["greeting"]});
    let probe = |mode: &'static str, hint: bool| {
        let schema = schema.clone();
        async move {
            let started = Instant::now();
            let r = chat_json_inner(settings, mode, "你是一个友好的助手。", "用一句话向我问好。", &schema, hint).await;
            (r, started.elapsed().as_millis() as u64)
        }
    };
    let ok_value = |v: &Value| v.get("greeting").and_then(|x| x.as_str()).is_some();
    if settings.structured_output != "auto" {
        let mode: &'static str = match settings.structured_output.as_str() {
            "json_schema" => "json_schema",
            "json_object" => "json_object",
            _ => "prompt",
        };
        return match probe(mode, true).await {
            (Ok(v), ms) if ok_value(&v) => TestResult { ok: true, mode: mode.into(), latency_ms: ms, message: "连接成功".into() },
            (Ok(v), _) => TestResult { message: format!("返回内容不符合预期 {}", truncate(&v.to_string(), 80)), ..Default::default() },
            (Err(e), _) => TestResult { message: e, ..Default::default() },
        };
    }
    let mut errors = Vec::new();
    for mode in ["json_schema", "json_object"] {
        match probe(mode, false).await {
            (Ok(v), ms) if ok_value(&v) => {
                return TestResult { ok: true, mode: mode.into(), latency_ms: ms, message: "连接成功".into() };
            }
            (Err(e), _) if e.starts_with(NOT_JSON) => errors.push(format!("{} 未生效", mode)),
            (Ok(_), _) => errors.push(format!("{} 未生效", mode)),
            (Err(e), _) => errors.push(format!("{} 不可用（{}）", mode, truncate(&e, 60))),
        }
    }
    match probe("prompt", true).await {
        (Ok(v), ms) if ok_value(&v) => TestResult {
            ok: true,
            mode: "prompt".into(),
            latency_ms: ms,
            message: format!("连接成功；服务端不执行结构化约束（{}），将依靠提示词输出 JSON", errors.join("，")),
        },
        (Ok(v), _) => TestResult { message: format!("返回内容不符合预期 {}", truncate(&v.to_string(), 80)), ..Default::default() },
        (Err(e), _) => TestResult { message: e, ..Default::default() },
    }
}

pub async fn list_models(settings: &LlmSettings) -> Result<Vec<String>, String> {
    let client = client(settings)?;
    let resp = request(&client, settings, "models").send().await.map_err(|e| format!("请求失败: {}", e))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("HTTP {}: {}", status, truncate(&text, 200)));
    }
    let data: Value = serde_json::from_str(&text).map_err(|_| "响应不是 JSON".to_string())?;
    let mut ids: Vec<String> = data["data"]
        .as_array()
        .map(|list| list.iter().filter_map(|m| m["id"].as_str().map(String::from)).collect())
        .unwrap_or_default();
    ids.sort();
    Ok(ids)
}

/// 单块最多输出的话题条数：条目过多会把 JSON 挤到输出上限被截断，截断抢救救不回时整块丢失
const MAX_CLIPS_PER_CHUNK: usize = 20;

fn topics_schema(titles: usize) -> Value {
    let score = json!({"type": "integer", "minimum": 1, "maximum": 10});
    json!({
        "type": "object",
        "properties": {
            "clips": {
                "type": "array",
                "maxItems": MAX_CLIPS_PER_CHUNK,
                "items": {
                    "type": "object",
                    "properties": {
                        "category": {"type": "string", "enum": ["搞笑", "高燃", "名场面", "翻车", "感人", "互动", "干货", "其他"]},
                        "start": {"type": "number"},
                        "end": {"type": "number"},
                        "titles": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": titles},
                        "tags": {"type": "array", "items": {"type": "string"}, "maxItems": 3},
                        "coverText": {"type": "string"},
                        "reason": {"type": "string"},
                        "evidence": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 3},
                        "scores": {
                            "type": "object",
                            "properties": {"funny": score, "complete": score, "streamer": score, "standalone": score},
                            "required": ["funny", "complete", "streamer", "standalone"]
                        }
                    },
                    "required": ["category", "start", "end", "titles", "tags", "coverText", "reason", "evidence", "scores"]
                }
            }
        },
        "required": ["clips"]
    })
}

fn profile_note(profile: Profile) -> &'static str {
    match profile {
        Profile::Reaction => "这是一场 reaction 直播：主播边看作品边解说。“主播”行是主播的中文解说，“原片”行是正在观看的作品原声（可能是外语）。高光以主播的反应、吐槽和互动为核心，不要把原片情节当成主播的表现。",
        Profile::Game => "这是一场游戏直播。高光通常是精彩操作、意外翻车、搞笑互动或情绪爆发，要结合主播的解说判断。",
        Profile::Chat => "这是一场杂谈直播。高光通常是有趣的观点、完整的小故事、和观众的精彩互动。",
    }
}

/// 封面字规则：分段切话题和单独重写封面字共用
macro_rules! cover_rule {
    () => {
        "coverText 是压在封面上的大字。观众先看封面再看标题，封面字要让人一眼看到这段的笑点、想点进来，并且和第一个标题讲同一件事、同一个笑点（封面是第一个标题的浓缩，不要标题写一件事、封面写另一件）：第一行点明这条切片在讲什么事——具体的人、物、事件，只看封面的人也能知道说的是什么，可以写成提问（如“被问工资多少”“第一次玩恐怖游戏”“外卖被偷了？”“我是干销售的”）；后面接爆点——主播最好笑、最冲、最夸张的那句原话（回怼、骂人、反转、自嘲都行，照抄或略缩短，如“那叫偷不叫拿！”“谁家好人凌晨三点退款！”）。「弹幕：……」的写法少用，只在观众那句话本身就是笑点时用。人名、作品名、游戏名按弹幕关键词、SC 原文的写法写。必须是这条切片里真实说过、发生过的，带上具体的人名、物名、游戏名；不要写“好友发牢骚好痛苦”“主播很无奈”这类第三人称概括或旁白，也不要把标题缩短了照搬。格式：最多 4 行，常见 2~3 行，行与行之间用一个空格隔开；每行一句完整短句、4~10 个字，不要把一句话从中间断开；合计不超过 24 字；可以用！？，不用 emoji；英文单词之间的空格照常保留。参考（同类切片封面字的写法，内容按本切片写，不要照搬）：外卖被偷了？ 那叫偷不叫拿！／被问工资多少 说出来吓死你！／第一次玩恐怖游戏 我不敢看了 别过来啊！／说好只玩一把 结果玩到天亮／弹幕：你好菜 我菜你还看三小时？／没有零食 我要闹了"
    };
}

const BASE_RULES: &str = concat!("你是B站直播切片编辑。给你一段直播录像的逐句转写和每分钟的弹幕情况，请把其中值得单独投稿的内容切成一条条切片。
规则：
1. 只能依据给出的转写与弹幕，不得编造其中没有的情节、人物、台词或观众反应；转写有识别错误时按上下文理解，不要放大。
2. 每条切片是一个完整的话题或事件：从这件事的起因开始（由观众提问、SC、弹幕引出的，从主播念这条提问开始；由游戏画面、原片或前面一句话引出的，从那里开始），到主播把这件事聊完为止。中间插了几句无关的 SC、感谢或操作，之后又回到这件事的，算同一条；主播转入别的话题不再回来时才结束。不要带上前后无关的内容。
3. start 取切片第一行的起始秒，end 取切片最后一行的结束秒，都必须是转写里出现的秒数。
4. 一件事只出一条：同一个话题里有几个笑点、中间穿插了几句弹幕互动，也合成一条，不要拆成几条短片；话题短、没有内容的单独一句不要切。
5. 弹幕只用来帮你发现观众反应强烈的地方，最终按转写内容判断；寒暄、催下播、念礼物感谢的段落不要切。
6. 只切有看点的内容：主播的金句和梗、对观众或 SC 的回怼、鲜明的观点、强烈的情绪反应、完整的小故事；平淡的过渡和闲聊不要输出。
   以下即使只有几句也要切：和其他主播联动、约定的进展（约谁玩什么、对方什么时候有空），粉丝会追；主播用声音表演回应（学猫叫、唱一句、模仿口音）；SC 或弹幕本身是好梗、主播接住了（笑出来或接一句评价）。
7. 分项评分 1~10：funny 有趣或精彩程度，只按主播自己的回应打（主播的金句、梗、回怼、名场面给高分）；complete 话题完整度（开头或结尾被本段转写截断的打低分）；streamer 主播的表现（观点、反应、情绪）；standalone 不看前后文能否看懂。
8. 标题 15~40 个汉字，用主播第一人称口吻或现场原话改写，把这件事的起因和 2~3 个笑点、信息点用感叹号、问号或逗号串起来，让人没点开就知道发生了什么。投稿时会统一加【主播名】前缀，所以标题开头不要再写主播名字，也不要写“主播”；需要指代主播时用“我”或观众对主播的常用称呼。可以加 1 个贴合情绪的 emoji（如 😠😱🥲😋），不必每条都加。不夸大、不编造，能点名的人物、游戏、作品要点名，不写“某UP主”“看番看到角色”这类含糊说法。人名、作品名、游戏名按「弹幕关键词」、SC 原文或弹幕原文的写法写，转写里的同音错字要改过来（如转写是“艾尔登发环”、弹幕写“艾尔登法环”，就写“艾尔登法环”）。标题写法参考文末的「标题参考」。", cover_rule!(), "
   tags 1~3 个，只写具体的人名、游戏、赛事、作品或梗名（如 LPL、KDA、李世民），不要写“搞笑”“互动”“吐槽”这类泛词。
9. evidence 逐字摘抄 1~3 句该切片内的转写原文（不要改写）；reason 用一两句话说明推荐理由：亮点是什么、起止为什么选在这里。
10. 切片必须以主播的发言为主：「原片」行是正在播放的作品原声，不算主播内容；「原片+主播插话」行里有主播的话。原片情节再精彩，主播没怎么说话也不要切，原片只能作为主播吐槽、观点、反应的铺垫。看番、看视频时主播接连惊呼、大笑、吐槽（如“好大”“我不敢看了”）的段落算主播的反应，可以切，从引发反应的那段原片开始。streamer 分按主播实际说了什么、说了多少来打，主播行很少时 streamer 不超过 3。
11. 观众点歌、让主播看视频的段落：从主播念这条点歌或请求开始，播放的歌或视频作为铺垫一起切进去（播放部分超过 60 秒的只保留与主播反应相关的部分），到主播评价完为止。
12. 「念SC」行是主播在朗读观众的 SC，内容是观众写的，不是主播的表现；「念SC+主播」行里夹着主播自己的话；行尾的（SC原文：…）是这条 SC 的原文，识别有误时以原文为准。
    「念弹幕」行同口径：主播在念观众的普通弹幕，行尾（弹幕原文：…）是那条弹幕的原文；由观众提问或吐槽引出的有趣回应，与「念SC」一样算好素材。
    - SC 写得再好笑，主播只是念完、附和或说“不知道”的，funny 和 streamer 都不超过 4，一般不要切；主播的回应只有一两句的一般也不单独切，第 6 条列出的几类除外。
    - 由 SC 引出的切片，start 取这条 SC 第一行「念SC」的起始秒（包括“谢谢某某的 SC”）；end 取主播回应这条 SC 的最后一句，不要包含下一条「念SC」。几条 SC 聊的是同一件事、主播连着回应的，可以合成一条。");

/// 没配竞品时的通用标题示例：只示范写法，不带具体主播的人名和梗
const GENERIC_TITLE_EXAMPLES: &str = "女朋友的狗丢了，我没哭她先凶我！／被问工资多少！说出来怕你们不信！／说好只玩一把结果玩到天亮！明天上班怎么办？！／你们把看直播当任务啊，一天不来能咋的？有空就看没空就歇／展示一堆东西不卖仅馋人，不卖你挂出来干嘛😠／第一次玩恐怖游戏！开门就被吓到摔耳机！";

/// 有该主播竞品标题时用竞品标题，否则用通用示例；每条一行
pub fn title_examples(room: &str) -> String {
    let list: Vec<&str> = if room.trim().is_empty() { GENERIC_TITLE_EXAMPLES.split('／').collect() } else { room.lines().collect() };
    list.iter().map(|t| format!("- {}", t.trim())).filter(|t| t.len() > 2).collect::<Vec<_>>().join("\n")
}

pub struct ChunkInput<'a> {
    pub room_title: &'a str,
    pub streamer: &'a str,
    pub transcript: &'a str,
    pub danmaku: &'a str,
    pub max_secs: i64,
    /// 标题参考：该主播竞品切片的标题，没有时用通用示例（见 title_examples）
    pub title_examples: &'a str,
}

/// 单条切片时长上限：同主播竞品切片中位约 2 分钟、长的到 4~7 分钟，
/// 与设置里的「最长时长」取小
const MAX_TOPIC_SECS: i64 = 300;

/// 把一段转写切成若干话题切片，返回 `(切片, 输出是否被截断)`。
/// 截断时只保留字段完整的条目（尾部半截条目丢掉），一条都没救回来按失败处理。
pub async fn segment_topics(settings: &LlmSettings, mode: &str, profile: Profile, titles: usize, input: &ChunkInput<'_>) -> Result<(Vec<TopicClip>, bool), String> {
    let system = format!(
        "{}\n{}\n主播名字：{}。一件事通常 60~180 秒，讲清前因后果为准；只有几句的短互动可以 30 秒左右；聊得久的可以更长，但不超过 {} 秒。每条给出 {} 个不同角度的标题。没有值得切的内容时 clips 为空数组。本段最多输出 {} 条：高光多时优先保留最精彩的，条目过多会把 JSON 写到长度上限被截断，反而丢掉后面的所有内容。\n\n标题参考（学写法：第一人称、现场原话、起因加笑点；里面的人名和事件与本场无关，不要照搬）：\n{}",
        BASE_RULES,
        profile_note(profile),
        input.streamer,
        input.max_secs.min(MAX_TOPIC_SECS),
        titles,
        MAX_CLIPS_PER_CHUNK,
        title_examples(input.title_examples)
    );
    let user = format!(
        "直播间标题：{}\n\n转写（每行：[起止秒][说话方|情绪/事件] 文本）：\n{}\n\n每分钟弹幕：\n{}",
        input.room_title, input.transcript, input.danmaku
    );
    let (value, truncated) = chat_json_partial(settings, mode, &system, &user, &topics_schema(titles)).await?;
    let clips: Vec<TopicClip> = serde_json::from_value(value["clips"].clone()).map_err(|e| format!("模型输出字段不完整: {}", e))?;
    if !truncated {
        return Ok((clips, false));
    }
    let clips = complete_clips(clips);
    if clips.is_empty() {
        return Err("模型输出被截断（达到输出长度上限），没有抢救出完整条目".into());
    }
    Ok((clips, true))
}

/// 截断抢救后的条目可能缺字段，只留起止、标题、证据都齐的
fn complete_clips(clips: Vec<TopicClip>) -> Vec<TopicClip> {
    clips.into_iter().filter(|c| c.end > c.start && !c.titles.is_empty() && !c.evidence.is_empty()).collect()
}

/// 精修结果：在给定的编号行里重新选定起止，并给出保留与否和档位
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Refined {
    pub start_line: usize,
    pub end_line: usize,
    pub highlight_line: usize,
    pub keep: bool,
    pub grade: String,
    pub reason: String,
    /// 按精修后的起止核对过的第一个标题、封面字：原来的对得上就照抄，讲的事不在新起止内就重写
    #[serde(default)]
    pub title: String,
    #[serde(default, rename = "coverText")]
    pub cover_text: String,
    /// 字幕纠错建议：orig 与转写原文一字不差才采纳，服务端逐条校验后进评阅页
    #[serde(default, rename = "textFixes")]
    pub text_fixes: Vec<TextFix>,
}

/// 一条字幕纠错：orig 必须与字幕原文一字不差（防模型乱改），fixed 为整句修正
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextFix {
    #[serde(default)]
    pub start_line: usize,
    #[serde(default)]
    pub orig: String,
    #[serde(default)]
    pub fixed: String,
}

const REFINE_RULES: &str = "你是B站直播切片编辑，正在精修一条候选切片的起止，并判断它值不值得投稿。给你候选切片前后各约 150 秒的逐句转写，每行开头是行号；「主播」是主播的话，「念SC」是主播在朗读观众的 SC（不是主播的表现），「念SC+主播」夹着主播自己的话，「念弹幕」是主播在念观众的普通弹幕（同样不是主播的表现，行尾附弹幕原文），「原片」是正在播放的视频或歌曲；行尾【弹幕N】是这句话前后几秒内的弹幕条数，观众反应一般比主播晚几秒，弹幕突然变多的地方通常是笑点。
规则：
1. 起点：从这件事的起因开始，让没看直播的人从第一句就能看懂。由 SC、提问、点歌引出的，从这条「念SC」的第一行开始（包括“谢谢某某的SC”）；主播自己引出的，从主播开始说这件事的第一句开始。起因不一定是 SC：引发反应的游戏画面或原片、前面埋下的那句话（如先说“我就不买”、后面才被偷）也是起因，在候选范围之前的要往前补；前面无关的内容要去掉。
2. 终点：到主播把这件事彻底聊完为止。中间插了一两条无关的 SC、礼物感谢或游戏操作，之后主播又回到这件事接着聊的，算同一件事，切到最后一次聊完；点歌、看视频的，切到主播听完、看完并评价完。只有主播转入别的话题、不再回来时才停。不要带上前后无关的内容，但也不要在主播还在聊这件事时提前结束：好切片通常要讲清前因后果，一两分钟很常见。
3. keep：主播只是念完 SC、附和几句、说“不知道”，没有自己的笑点或观点的；不看前文就看不懂的，keep 为 false。以下即使很短也保留：主播用声音表演回应（学猫叫、唱一句、模仿口音）；SC 或弹幕本身是好梗、主播接住了（笑出来或接一句评价）；和其他主播联动、约定的进展通报（如约谁玩什么、对方什么时候有空）。
4. grade 逐条对照下面的标准，不满足就往下降一档：
   A＝有明确的笑点或金句，主播反应强烈，弹幕有明显增多，不看前后文也能看懂，值得优先投稿；
   B＝主播有自己的笑点或鲜明观点，不看前后文能看懂，弹幕有反应；
   C＝其余情况，包括：看视频时插一两句吐槽、对剧情或史实的普通评论、观点平淡、弹幕没有反应、需要前文背景才能看懂。
   逐条独立评级，不按比例分配，可以没有 A。转写未标【弹幕N】表示缺少弹幕数据，不能当作没有反应，不据此降档。
   highlightLine：在起止内选最能体现这个标题的主播本人发言或反应行号，不能选纯念SC、念弹幕或纯原片。keep 为 false 时填 startLine。
5. 只能依据转写判断，转写有识别错误时按上下文理解。先写 reason：一句话说明起止为什么选在这里、为什么是这个档位；再按 reason 的结论填 keep 和 grade，两者必须与 reason 一致。
6. 字幕纠错（textFixes）：转写是语音识别生成的，会压成字幕给观众看，规划时顺带纠错——只修「明显读不通、明显同音/形近错字、明显漏字」和写错的人名、作品名、游戏名（以弹幕关键词、SC 原文、弹幕原文的写法为准），宁缺毋滥，没有就给空数组 []。
   orig 抄对应行的转写文字（不含行号、方括号标注和行尾括号里的原文）；fixed 是整句修正后的文字，只改错字，不润色、不删语气词、不改写句式；最多 10 条，按错得最明显的挑。
7. title、coverText：定好起止后，核对候选给的标题和封面字。两者讲的事都在你定的起止内、且讲的是同一个点，就原样照抄；有一个讲的事不在起止内（被你切掉了），或两者各讲一件事，就按新起止重写不对的那个，让封面字和标题讲同一件事、同一个笑点。
   起点往前补了起因时，标题和封面字仍写这段的主要笑点（主播反应最强、弹幕最多的那件事），起因只作铺垫，不要把标题改成只讲开头的引子。
   标题 15~40 字，用主播第一人称口吻或现场原话，起因加笑点，用感叹号、问号或逗号串起来，开头不写主播名字。封面字 2~3 行，行与行之间用一个空格隔开，每行 4~10 字，合计不超过 24 字：第一行点明这件事，后面接主播最冲、最好笑的那句原话；不用 emoji。";

/// 杂谈场的卖点常是完整的观点或答题，不一定有笑点，评级标准单独说明
fn refine_profile_note(profile: Profile) -> &'static str {
    match profile {
        Profile::Chat => "\n杂谈直播评级补充：主播把一个观点讲完整、把观众的提问答完（有自己的结论或态度），即使没有强笑点也可以评 B，观点鲜明、有金句的评 A；30 秒以内只回一两句的最高评 C。",
        _ => "",
    }
}

pub struct RefineInput<'a> {
    pub streamer: &'a str,
    /// 候选的第一个标题
    pub topic: &'a str,
    /// 候选的封面字
    pub cover: &'a str,
    pub reason: &'a str,
    pub lines: &'a str,
    pub proposed: (usize, usize),
    pub last_line: usize,
    /// 这段时间的弹幕关键词（人名、作品名写法的参照），没有时为空
    pub terms: &'a str,
}

/// 单条候选切片的精修：重新定起止、判断保留与否并分档
/// 封面字最多几行、总共几个字、每行几个字（不算空格，半角字符算半个）：再多封面字号就会被压得太小
const COVER_MAX_LINES: usize = 4;
const COVER_MAX_CHARS: f64 = 28.0;
const COVER_MAX_LINE_CHARS: f64 = 10.0;

/// 去掉封面字里的 emoji（封面字体没有 emoji 字形，渲染出来是方框）
pub fn clean_cover_text(text: &str) -> String {
    text.chars().filter(|&c| !matches!(c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0xFE0F | 0x200D)).collect::<String>().trim().to_string()
}

/// 封面字按行拆开：空格分行，英文单词之间的空格（两侧都是字母或数字）不分行，与前端 splitCoverText 一致
fn cover_lines(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.trim().chars().collect();
    let mut lines = vec![String::new()];
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_whitespace() {
            lines.last_mut().unwrap().push(c);
            continue;
        }
        let prev = chars[..i].iter().rev().find(|c| !c.is_whitespace());
        let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
        if prev.is_some_and(|p| p.is_ascii_alphanumeric()) && next.is_some_and(|n| n.is_ascii_alphanumeric()) {
            if !lines.last().unwrap().ends_with(' ') {
                lines.last_mut().unwrap().push(' ');
            }
        } else if !lines.last().unwrap().is_empty() {
            lines.push(String::new());
        }
    }
    lines.into_iter().filter(|l| !l.is_empty()).collect()
}

fn cover_units(text: &str) -> f64 {
    text.chars().filter(|c| !c.is_whitespace()).map(|c| if c.is_ascii() { 0.5 } else { 1.0 }).sum()
}

/// 封面字是否合格：非空、行数、总字数、每行字数都不超限
pub fn cover_text_ok(text: &str) -> bool {
    let lines = cover_lines(text);
    !lines.is_empty()
        && lines.len() <= COVER_MAX_LINES
        && cover_units(text) <= COVER_MAX_CHARS
        && lines.iter().all(|l| cover_units(l) <= COVER_MAX_LINE_CHARS)
}

pub struct CoverInput<'a> {
    pub streamer: &'a str,
    pub titles: &'a [String],
    /// 切片内逐句转写，行尾【弹幕N】是这句前后的弹幕条数
    pub lines: &'a str,
    /// 切片内观众刷得最多的弹幕和 SC
    pub danmaku: &'a str,
    /// 弹幕关键词（人名、作品名的正确写法）
    pub terms: &'a str,
}

/// 给一条切好的切片单独写封面字（分段时给的封面字为空或超长时用）：只看这条切片（逐句转写带弹幕数、观众刷得最多的弹幕），不判断值不值得切。
/// 模型先写 3 个不同角度的候选再选出最好的；选中的不合格（行数、字数超限）就换一个合格的候选，
/// 都不合格时把上一版带上重写一次，还不行就返回选中的那个（前端会合并多出的行、拆开过长的行）
pub async fn write_cover(settings: &LlmSettings, mode: &str, input: &CoverInput<'_>) -> Result<String, String> {
    let system = format!(
        "你是B站直播切片封面编辑，给一条已经切好的直播切片写封面大字。主播名字：{}。\n{}\n先在 candidates 里写 3 个不同角度的封面字（如：事件+主播金句、提问+主播回答、事件+反转），再在 best 里填最好笑、最让人想点开的那个的序号（从 0 开始）。弹幕数突然变多的句子通常就是笑点。",
        input.streamer,
        cover_rule!()
    );
    let schema = json!({
        "type": "object",
        "properties": {
            "candidates": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 3},
            "best": {"type": "integer", "minimum": 0, "maximum": 2}
        },
        "required": ["candidates", "best"]
    });
    let danmaku = if input.danmaku.is_empty() { "（无）" } else { input.danmaku };
    let base = format!(
        "切片标题：{}\n\n切片转写（每行：[起止秒][说话方] 文本【弹幕N】）：\n{}\n\n切片里观众刷得最多的弹幕：\n{}{}",
        input.titles.join("／"),
        input.lines,
        danmaku,
        if input.terms.is_empty() { String::new() } else { format!("\n\n弹幕关键词（观众集中提到的词，人名、作品名、游戏名的写法以这里为准）：\n{}", input.terms) }
    );
    let mut chosen = String::new();
    for round in 0..2 {
        let user = if round == 0 { base.clone() } else { format!("{}\n\n上一版封面字太长、单行太长或行数太多，要写得更短：{}", base, chosen) };
        let value = chat_json(settings, mode, &system, &user, &schema).await?;
        let cands: Vec<String> = value["candidates"].as_array().map(|a| a.iter().filter_map(|v| v.as_str()).map(clean_cover_text).filter(|t| !t.is_empty()).collect()).unwrap_or_default();
        if cands.is_empty() {
            continue;
        }
        let best = value["best"].as_u64().unwrap_or(0) as usize;
        chosen = cands.get(best).cloned().unwrap_or_else(|| cands[0].clone());
        if cover_text_ok(&chosen) {
            return Ok(chosen);
        }
        if let Some(ok) = cands.iter().find(|t| cover_text_ok(t)) {
            return Ok(ok.clone());
        }
    }
    if chosen.is_empty() {
        return Err("模型没有给出封面字".into());
    }
    Ok(chosen)
}

pub async fn refine_clip(settings: &LlmSettings, mode: &str, profile: Profile, input: &RefineInput<'_>) -> Result<Refined, String> {
    let system = format!("{}\n{}{}\n主播名字：{}。", REFINE_RULES, profile_note(profile), refine_profile_note(profile), input.streamer);
    let terms = if input.terms.is_empty() { String::new() } else { format!("\n\n弹幕关键词（观众集中提到的词，人名、作品名、游戏名的写法以这里为准）：\n{}", input.terms) };
    let user = format!(
        "候选切片：第 {}~{} 行\n标题：{}\n封面字：{}\n初选理由：{}\n\n转写（行号 [起止秒][说话方] 文本【弹幕N】）：\n{}{}",
        input.proposed.0, input.proposed.1, input.topic, input.cover, input.reason, input.lines, terms
    );
    let line = json!({"type": "integer", "minimum": 0, "maximum": input.last_line});
    let schema = json!({
        "type": "object",
        "properties": {
            "startLine": line, "endLine": line, "highlightLine": line,
            // reason 放在 keep、grade 前面：模型按顺序生成，先写理由再定档，
            // 否则会先拍一个档位，理由写到最后结论却更高（实测 530 条里 336 条字段比理由低一档）
            "reason": {"type": "string"},
            "keep": {"type": "boolean"},
            "grade": {"type": "string", "enum": ["A", "B", "C"]},
            "title": {"type": "string"},
            "coverText": {"type": "string"},
            "textFixes": {
                "type": "array",
                "maxItems": 10,
                "items": {
                    "type": "object",
                    "properties": {
                        "startLine": {"type": "integer", "minimum": 0, "maximum": input.last_line},
                        "orig": {"type": "string"},
                        "fixed": {"type": "string"}
                    },
                    "required": ["startLine", "orig", "fixed"]
                }
            }
        },
        "required": ["startLine", "endLine", "highlightLine", "reason", "keep", "grade", "title", "coverText", "textFixes"]
    });
    let value = chat_json(settings, mode, &system, &user, &schema).await?;
    let x: Refined = serde_json::from_value(value).map_err(|e| format!("模型输出字段不完整: {}", e))?;
    if x.end_line > input.last_line || !(x.start_line..=x.end_line).contains(&x.highlight_line)
        || !matches!(x.grade.as_str(), "A" | "B" | "C") || x.reason.trim().is_empty()
    {
        return Err("模型返回的精修行号、档位或理由无效".into());
    }
    Ok(x)
}

fn normalize(s: &str) -> Vec<char> {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

/// 证据与转写中最接近的一段之间的编辑距离（增删改各算 1）：
/// 容忍语音识别的错字，也容忍模型引用时省掉或多出的语气词
fn min_substring_edit_distance(e: &[char], hay: &[char]) -> usize {
    let mut prev = vec![0usize; hay.len() + 1];
    for (i, &ce) in e.iter().enumerate() {
        let mut cur = vec![i + 1; hay.len() + 1];
        for (j, &ch) in hay.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ce != ch)).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev.into_iter().min().unwrap_or(e.len())
}

/// 字幕纠错是否可采纳：orig 要对得上这句转写，fixed 只能是小改（防止模型改写句子）。
/// 都按去掉标点后的文字比较；orig 允许 20% 的差异（模型抄写时的出入），fixed 与原句差异不超过 30%（短句至少可改 1 字）
pub fn text_fix_acceptable(line: &str, orig: &str, fixed: &str) -> bool {
    let (line, orig, fixed) = (normalize(line), normalize(&strip_line_tags(orig)), normalize(fixed));
    if line.is_empty() || fixed.is_empty() || fixed == line {
        return false;
    }
    let dist = |a: &[char], b: &[char]| -> usize {
        let mut prev: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.iter().enumerate() {
            let mut cur = vec![i + 1; b.len() + 1];
            for (j, cb) in b.iter().enumerate() {
                cur[j + 1] = (prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1);
            }
            prev = cur;
        }
        prev[b.len()]
    };
    let changed = dist(&fixed, &line);
    dist(&orig, &line) * 5 <= line.len() && (changed <= 1 || changed * 10 <= line.len() * 3)
}

/// 去掉模型照抄进证据的行首标注，如 [1099.4-1103.7s][念SC|HAPPY/BGM]
fn strip_line_tags(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '[' => depth += 1,
            ']' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// 每条证据去掉标注和标点后，与转写中最接近一段的差异不超过 20%
pub fn evidence_valid(evidence: &[String], transcript_text: &str) -> bool {
    let hay = normalize(transcript_text);
    let items: Vec<Vec<char>> = evidence.iter().map(|e| normalize(&strip_line_tags(e))).filter(|e| !e.is_empty()).collect();
    !items.is_empty() && items.iter().all(|e| min_substring_edit_distance(e, &hay) * 5 <= e.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_must_come_from_transcript() {
        let transcript = "我觉得这个人设丑到我想报警。尤其是这个查理亚，看着像女主！";
        assert!(evidence_valid(&["人设丑到我想报警".into()], transcript));
        // 少量识别差异可以接受
        assert!(evidence_valid(&["尤其是这个查理啊看着像女主".into()], transcript));
        // 原文没有的情节
        assert!(!evidence_valid(&["原片突然喊出塔利亚".into()], transcript));
        assert!(!evidence_valid(&[], transcript));
        // 引用时省掉了语气词
        let t2 = "坐呀，躺啊。正常啊。啊，你一会儿还犯困呢。现场就是。";
        assert!(evidence_valid(&["坐呀，躺啊。正常啊。你一会儿还犯困呢。".into()], t2));
        // 照抄了行首标注
        assert!(evidence_valid(&["[4573.0-4578.2s][主播|HAPPY] 坐呀，躺啊。正常啊。".into()], t2));
        // 编造的话，即便夹着几个原文字也不算
        assert!(!evidence_valid(&["坐着躺着都不行你快去医院看看吧".into()], t2));
    }

    #[test]
    fn cover_text_limits_lines_and_chars() {
        assert!(cover_text_ok("因为是朋友 所以硬着头皮喝了"));
        // 英文单词间的空格不分行，半角字符算半个字
        assert!(cover_text_ok("萌新过生日 求个可爱的！ Happy birthday！"));
        assert!(!cover_text_ok("萌新过生日 Happy birthday my dear friend！"));
        assert!(!cover_text_ok("  "));
        assert!(!cover_text_ok("一 二 三 四 五"));
        assert!(!cover_text_ok("只能用轮椅玩游戏的人 都将度过非常失败的一生！ 无用轮椅还要被说"));
        // 单行太长
        assert!(!cover_text_ok("最喜欢的UP主 真掏结婚证了？恭喜！但好意外啊"));
        assert_eq!(clean_cover_text("谁家直播间发全勤奖 😠"), "谁家直播间发全勤奖");
    }

    #[test]
    fn refined_parses_text_fix_line_numbers() {
        // 模型按 schema 返回 camelCase 字段；行号读丢会让所有纠错都去比第 0 行而被拒
        let r: Refined = serde_json::from_str(
            r#"{"startLine":3,"endLine":9,"highlightLine":6,"reason":"回应完整","keep":true,"grade":"B","textFixes":[{"startLine":5,"orig":"楠姐","fixed":"奶姐"}]}"#,
        )
        .unwrap();
        assert_eq!(r.highlight_line, 6);
        assert_eq!(r.text_fixes.len(), 1);
        assert_eq!(r.text_fixes[0].start_line, 5);
        assert!(r.title.is_empty() && r.cover_text.is_empty());
        let r: Refined = serde_json::from_str(r#"{"startLine":1,"endLine":2,"highlightLine":2,"reason":"金句","keep":true,"grade":"A","title":"新标题","coverText":"一行 两行"}"#).unwrap();
        assert_eq!((r.title.as_str(), r.cover_text.as_str()), ("新标题", "一行 两行"));
    }

    #[test]
    fn text_fix_accepts_small_corrections_only() {
        let line = "谢谢小光年的SC楠姐，点个绿色，没时间的话";
        assert!(text_fix_acceptable(line, "谢谢小光年的SC楠姐，点个绿色，没时间的话", "谢谢小光年的SC奶姐，点个歌，没时间的话"));
        // 模型抄 orig 时带了行尾标注、漏了标点也认
        assert!(text_fix_acceptable(line, "[12.0-15.0s][念SC] 谢谢小光年的SC楠姐点个绿色没时间的话", "谢谢小光年的SC奶姐，点个绿色，没时间的话"));
        // 改写整句不认；对不上这一句不认
        assert!(!text_fix_acceptable(line, line, "感谢小光年送的醒目留言，奶姐想听首歌"));
        assert!(!text_fix_acceptable(line, "今天天气不错我们出去玩吧好不好", "今天天气不错"));
    }

    #[test]
    fn parses_fenced_json() {
        assert_eq!(parse_content("```json\n{\"ok\": true}\n```").unwrap()["ok"], true);
        assert_eq!(parse_content("好的：{\"ok\": true} 完成").unwrap()["ok"], true);
        // 模型先复述 schema 再给结果
        let echoed = r#"{"type":"object","properties":{"ok":{"type":"boolean"}}} {"ok": true, "note": "a}b"}"#;
        assert_eq!(parse_content(echoed).unwrap()["ok"], true);
    }

    #[test]
    fn diagnoses_reasoning_only_response() {
        // 真实抓到的 glm-5.3-flash 响应：content 为空，思考占了全部额度
        let data = serde_json::json!({
            "choices": [{
                "finish_reason": "length",
                "message": { "content": "", "reasoning_content": "The user is asking me..." }
            }]
        });
        let err = diagnose_empty_output(&data).expect("应判定为失败");
        assert!(err.contains("思考"), "应指出额度被思考占用: {err}");
    }

    #[test]
    fn reasoning_with_content_is_not_an_error() {
        // 思考后给出了内容，正常
        let data = serde_json::json!({
            "choices": [{
                "finish_reason": "stop",
                "message": { "content": "{\"ok\":true}", "reasoning_content": "thinking..." }
            }]
        });
        assert!(diagnose_empty_output(&data).is_none());
    }

    #[test]
    fn plain_truncation_still_reported_as_length() {
        // 非推理模型被截断：没有 reasoning，content 有内容但被切断
        let data = serde_json::json!({
            "choices": [{
                "finish_reason": "length",
                "message": { "content": "{\"clips\":[{\"start\":1" }
            }]
        });
        let err = diagnose_empty_output(&data).expect("应报截断");
        assert!(err.contains("截断"), "{err}");
    }

    #[test]
    fn normal_response_passes_diagnosis() {
        let data = serde_json::json!({
            "choices": [{ "finish_reason": "stop", "message": { "content": "{}" } }]
        });
        assert!(diagnose_empty_output(&data).is_none());
    }

    #[test]
    fn truncated_topics_keep_only_complete_clips() {
        // 截断在第二条的证据里：第一条完整保留，第二条缺证据丢掉
        let cut = r#"{"clips":[{"start":10,"end":70,"titles":["甲"],"evidence":["一句"]},{"start":80,"end":120,"titles":["乙"],"evidence":["半"#;
        let clips: Vec<TopicClip> = serde_json::from_value(parse_content(cut).unwrap()["clips"].clone()).unwrap();
        let kept = complete_clips(clips);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].titles[0], "甲");
    }

    #[test]
    fn backoff_respects_retry_after() {
        assert_eq!(backoff(0, Some(7)), Duration::from_secs(7));
        assert_eq!(backoff(0, Some(600)), Duration::from_secs(MAX_RETRY_AFTER_SECS));
        assert_eq!(backoff(1, None), Duration::from_secs(8));
    }

    #[test]
    fn salvages_truncated_topic_json() {
        // 截断在键名中间：丢掉半截的键值对，前面的条目完整救回
        let cut_key = r#"{"clips":[{"start":10,"end":20,"titles":["你好"],"eviden"#;
        let v = parse_content(cut_key).unwrap();
        let clips = v["clips"].as_array().unwrap();
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0]["titles"][0], "你好");

        // 截断在字符串值中间：最后一个安全点是逗号，半截字符串整段丢掉
        let cut_str = r#"{"clips": [{"start": 5, "titles": ["a", "b"#;
        let v = parse_content(cut_str).unwrap();
        assert_eq!(v["clips"][0]["titles"].as_array().unwrap().len(), 1);

        // 多条话题救回前面的；尾部可能留一个半截条目（截断点落在条目内部的逗号），
        // 由调用方按字段校验（end<=start / 时长下限）过滤，这里只验证不整块丢失
        let cut_multi = r#"{"clips":[{"start":1,"end":2},{"start":3,"end":4},{"start":5,"end":"#;
        let v = parse_content(cut_multi).unwrap();
        assert!(v["clips"].as_array().unwrap().len() >= 2);

        // 没有截断的正常 JSON 不走抢救
        assert_eq!(parse_content(r#"{"ok": true}"#).unwrap()["ok"], true);

        // 只有裸键没有任何安全切点：救不了
        assert!(parse_content(r#"{"a":"#).is_none());
        // 根本不是 JSON
        assert!(parse_content("模型拒绝了请求").is_none());
    }
}
