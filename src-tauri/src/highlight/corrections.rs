//! 转写纠错表：语音识别对固定称呼的稳定误识别（“奶姐”识别成“楠姐/梅姐”、“SC”识别成“s z/a z”），
//! 读转写时按表替换，大模型、评阅页字幕和压制字幕都用纠正后的文本。识别缓存不改，改表即时生效。
//!
//! 通用规则写在代码里；主播专属的在录播管理「转写纠错」里配置，存在 live_room_settings.asr_corrections：
//! `[{"from": ["楠姐", "梅姐"], "to": "奶姐", "exceptNext": []}]`

use serde::{Deserialize, Serialize};

use super::asr::AsrSegment;
use crate::db::Db;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub from: Vec<String>,
    pub to: String,
    /// 匹配位置后面紧跟这些内容时不替换（如“那姐妹”）
    #[serde(default)]
    pub except_next: Vec<String>,
}

/// “谢谢某某的 SC”里的 SC 常被识别成两三个字母；带上“的”限定在这个句式里
fn builtin_rules() -> Vec<Rule> {
    let sc = ["s c", "s z", "a z", "a c", "n c", "n z", "s d", "s g", "sz", "az", "ac"];
    vec![Rule { from: sc.iter().map(|v| format!("的{}", v)).collect(), to: "的SC".into(), except_next: Vec::new() }]
}

/// 内置的通用规则，配置页展示用
pub fn builtin() -> Vec<Rule> {
    builtin_rules()
}

/// 该主播配置的规则；没配置或读不出来时为空
pub fn room_rules(db: &Db, room_id: &str) -> Vec<Rule> {
    db.with_conn(|c| c.query_row("SELECT asr_corrections FROM live_room_settings WHERE room_id = ?1", [room_id], |r| r.get::<_, Option<String>>(0)))
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// 整理后保存：去掉空白和空项、错误写法与正确写法相同的项，没有错误写法或正确写法的规则整条丢弃
pub fn save_room_rules(db: &Db, room_id: &str, rules: Vec<Rule>, now: &str) -> Result<Vec<Rule>, String> {
    let clean = |v: Vec<String>| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for s in v.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            if !out.contains(&s) {
                out.push(s);
            }
        }
        out
    };
    let rules: Vec<Rule> = rules
        .into_iter()
        .map(|r| {
            let to = r.to.trim().to_string();
            Rule { from: clean(r.from).into_iter().filter(|f| *f != to).collect(), to, except_next: clean(r.except_next) }
        })
        .filter(|r| !r.from.is_empty() && !r.to.is_empty())
        .collect();
    let raw = serde_json::to_string(&rules).map_err(|e| e.to_string())?;
    db.with_conn(|c| {
        c.execute(
            "INSERT INTO live_room_settings (room_id, asr_corrections, update_time) VALUES (?1, ?2, ?3) \
             ON CONFLICT(room_id) DO UPDATE SET asr_corrections = excluded.asr_corrections, update_time = excluded.update_time",
            (room_id, &raw, now),
        )
    })
    .map_err(|e| format!("保存纠错表失败: {}", e))?;
    Ok(rules)
}

/// 通用规则 + 该主播的规则
pub fn load_rules(db: &Db, room_id: &str) -> Vec<Rule> {
    let mut rules = builtin_rules();
    rules.extend(room_rules(db, room_id));
    rules
}

pub fn correct_text(text: &str, rules: &[Rule]) -> String {
    let mut out = text.to_string();
    for rule in rules {
        for from in rule.from.iter().filter(|f| !f.is_empty() && **f != rule.to) {
            out = replace_guarded(&out, from, &rule.to, &rule.except_next);
        }
    }
    out
}

/// 逐处替换；以字母数字结尾的词后面紧跟字母数字时不算（“的s c”不改“的s cat”）。
/// 正确写法包含错误写法时（“淇琳”→“奶淇琳”），已经是正确写法的地方不再替换，避免改成“奶奶淇琳”
fn replace_guarded(text: &str, from: &str, to: &str, except_next: &[String]) -> String {
    let ends_alnum = from.chars().last().is_some_and(|c| c.is_ascii_alphanumeric());
    // from 在 to 里的各个字节偏移
    let inner: Vec<usize> = to.match_indices(from).map(|(k, _)| k).collect();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while let Some(i) = text[pos..].find(from).map(|i| pos + i) {
        let after = &text[i + from.len()..];
        let already_correct = inner.iter().any(|&k| i >= k && text.is_char_boundary(i - k) && text[i - k..].starts_with(to));
        let blocked = already_correct
            || except_next.iter().any(|e| after.starts_with(e.as_str()))
            || (ends_alnum && after.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()));
        out.push_str(&text[pos..i]);
        out.push_str(if blocked { from } else { to });
        pos = i + from.len();
    }
    out.push_str(&text[pos..]);
    out
}

/// 原始识别文本和二次识别文本都纠正；之后再应用评阅页的人工修改
pub fn apply(segments: &mut [AsrSegment], db: &Db, room_id: &str) {
    let rules = load_rules(db, room_id);
    for s in segments.iter_mut() {
        s.text = correct_text(&s.text, &rules);
        if let Some(zh) = &s.zh_text {
            s.zh_text = Some(correct_text(zh, &rules));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_spots_already_written_correctly() {
        let rules = vec![Rule { from: vec!["淇琳".into()], to: "奶淇琳".into(), except_next: vec![] }];
        assert_eq!(correct_text("淇琳来了，奶淇琳也来了", &rules), "奶淇琳来了，奶淇琳也来了");
    }

    #[test]
    fn corrects_fixed_names_with_guards() {
        let mut rules = builtin_rules();
        rules.push(Rule { from: vec!["楠姐".into(), "那姐".into()], to: "奶姐".into(), except_next: vec!["妹".into()] });
        assert_eq!(correct_text("谢谢小光年的s c楠姐，点个歌", &rules), "谢谢小光年的SC奶姐，点个歌");
        assert_eq!(correct_text("的sz今天被那姐训了", &rules), "的SC今天被奶姐训了");
        // 例外与词边界
        assert_eq!(correct_text("前面那姐妹刚来", &rules), "前面那姐妹刚来");
        assert_eq!(correct_text("我的s cat", &rules), "我的s cat");
    }

    #[test]
    fn room_rules_round_trip_and_clean() {
        let db = Db::new(std::path::PathBuf::from(":memory:")).unwrap();
        assert!(room_rules(&db, "r1").is_empty());
        let saved = save_room_rules(
            &db,
            "r1",
            vec![
                Rule { from: vec![" 楠姐 ".into(), "".into(), "楠姐".into(), "奶姐".into()], to: "奶姐".into(), except_next: vec![] },
                Rule { from: vec!["x".into()], to: " ".into(), except_next: vec![] },
            ],
            "2026-12-01T00:00:00Z",
        )
        .unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].from, vec!["楠姐".to_string()]);
        assert_eq!(room_rules(&db, "r1")[0].to, "奶姐");
        assert!(room_rules(&db, "r2").is_empty());
    }
}
