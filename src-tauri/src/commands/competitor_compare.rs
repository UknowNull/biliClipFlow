//! 竞品切片与本地切片的对比分析。
//!
//! 流程：
//! 1. 用竞品转写文本在本场 ASR 里做模糊匹配，定位到本场时间轴
//! 2. 与本地切片算交并比，判定完全覆盖 / 部分覆盖 / 未覆盖
//! 3. 未覆盖的再分四层归因：候选阶段 / 提示词规则 / ASR 缺失 / 声纹误判

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::Db;

/// 一段文本在本场时间轴上的位置
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocatedRange {
    pub start: f64,
    pub end: f64,
    /// 匹配到的本场文本（用于展示）
    pub text: String,
}

/// 覆盖判定
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Coverage {
    /// 交并比 ≥ 0.5，切点基本一致
    Full,
    /// 0 < 交并比 < 0.5，切到但边界偏差大
    Part,
    /// 完全没切
    Zero,
    /// 数据缺失，无法判定
    Skip,
}

/// 未覆盖的归因层级
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReasonLayer {
    /// 第 1 层：大模型切话题时没列出，或该段切分失败
    Candidate,
    /// 第 2 层：列成了话题但精修判不切或太短
    Rule,
    /// 第 3 层：该时段没有 ASR 文本
    AsrMissing,
    /// 第 4 层：主播说话占比不足（多为声纹判成原片或观众内容）
    Speaker,
}

/// 单条竞品的对比结果
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipComparison {
    pub competitor_clip_id: i64,
    pub bvid: String,
    pub title: String,
    pub up_uid: String,
    pub up_name: String,
    pub cover_url: String,
    pub duration_secs: f64,
    /// 竞品在本场对应的时间段；None 表示本场找不到对应内容
    pub located: Option<LocatedRange>,
    /// 与之重合度最高的本地切片
    pub mine_clip_id: Option<i64>,
    pub mine_title: String,
    pub mine_start: Option<f64>,
    pub mine_end: Option<f64>,
    pub iou: f64,
    pub coverage: Coverage,
    /// 未覆盖时的归因
    pub reason_layer: Option<ReasonLayer>,
    pub reason: String,
    /// 用户可采纳的优化建议
    pub suggestions: Vec<String>,
    pub status_note: String,
    /// 本地切片预览路径（双屏对比用）
    #[serde(default)]
    pub mine_video_path: String,
    /// 竞品视频路径（双屏对比用）
    #[serde(default)]
    pub competitor_video_path: String,
}

/// 交并比：(交集 / 并集)。两段完全不重叠时为 0。
pub fn iou(a_start: f64, a_end: f64, b_start: f64, b_end: f64) -> f64 {
    let inter = (a_end.min(b_end) - a_start.max(b_start)).max(0.0);
    if inter <= 0.0 {
        return 0.0;
    }
    let union = (a_end.max(b_end) - a_start.min(b_start)).max(0.0);
    if union <= 0.0 {
        0.0
    } else {
        inter / union
    }
}

/// 把文本切成用于匹配的字符集合（去掉标点、空白，统一小写）
fn normalize_for_match(text: &str) -> Vec<char> {
    text.chars()
        .filter(|c| !c.is_whitespace() && !is_punct(*c))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_punct(c: char) -> bool {
    matches!(
        c,
        '，' | '。' | '！' | '？' | '；' | '：' | '、' | '（' | '）' | '《' | '》'
            | '“' | '”' | '‘' | '’' | ',' | '.' | '!' | '?' | ';' | ':' | '(' | ')'
            | '"' | '\'' | '-' | '—' | '…'
    )
}

/// 保序字符覆盖率：needle 的字符按顺序出现在 haystack 中的比例。
pub fn ordered_coverage(needle: &[char], haystack: &[char]) -> f64 {
    if needle.is_empty() {
        return 0.0;
    }
    ordered_hits(needle, haystack) as f64 / needle.len() as f64
}

/// needle 的字符按顺序出现在 haystack 中的个数。
///
/// 用保序匹配而不是整句相似度，是因为主播每次说话措辞都会有出入，
/// 但词序基本稳定；整句相似度会被语序微调大幅拉低分数。
fn ordered_hits(needle: &[char], haystack: &[char]) -> usize {
    if needle.is_empty() || haystack.is_empty() {
        return 0;
    }
    let mut cursor = 0usize;
    let mut hit = 0usize;
    for &c in needle {
        while cursor < haystack.len() {
            if haystack[cursor] == c {
                cursor += 1;
                hit += 1;
                break;
            }
            cursor += 1;
        }
        if cursor >= haystack.len() {
            break;
        }
    }
    hit
}

/// 匹配阈值。实测本主播同场次竞品得分 0.51~1.00、错场次 0.20~0.32，
/// 取 0.40 留出两侧余量。
pub const LOCATE_THRESHOLD: f64 = 0.40;
/// 锚点字符数。太短区分度不够，太长则碎片段落拼不满
const ANCHOR_LEN: usize = 25;
/// 锚点滑动步长。取小值保证不跳过有效对齐位置
const ANCHOR_STRIDE: usize = 8;
/// 滑动窗口最多覆盖的秒数
const WIN_SECS: f64 = 120.0;
/// 粗定位保留的候选位置数。同一话题一场会提好几次，得分最高的锚点
/// 可能落在复述处（实测竞品真实位置在 23:51，最高锚点在 27:25），
/// 所以取前几个互不重叠的位置分别展开，按整段相似度选。
const TOP_HITS: usize = 3;
/// 整段相似度（LCS Dice）下限。锚点只有 25 个字，偶尔会在别的场次里
/// 碰巧过线；整段比对能拦下这类误定位。实测正确定位 0.35~0.95，
/// 误定位 0.14~0.24。
pub const SPAN_THRESHOLD: f64 = 0.30;
/// 判定「完全覆盖」的交并比阈值
pub const FULL_IOU: f64 = 0.5;

/// 在本场 ASR 段落里定位竞品文本，返回覆盖竞品完整时长的区间。
///
/// 分两步：
/// 1. 短锚点滑窗找出竞品大致落在本场哪个位置（锚点短、抗识别噪声）
/// 2. 从该位置出发，按**竞品视频时长**定窗口，取 LCS 相似度最高的区间
///
/// 不能只用短锚点定区间：25 个字只对应几秒语音，定位出来的区间远短于
/// 竞品真实时长（实测竞品 100 秒、定位 5 秒），交并比因此全是 0，覆盖
/// 判定失真。
///
/// 第 2 步用竞品视频时长而不是文本字数来约束窗口：字数随时间分布不均
/// （有沉默、有连说），而竞品切出来的就是一段连续视频，时长本身就是
/// 被切内容的准确长度。
///
/// `duration_secs` 未知（≤0）时退化为按字数估算。
pub fn locate_in_session(
    competitor_text: &str,
    segments: &[(f64, f64, String)],
    duration_secs: f64,
) -> Option<LocatedRange> {
    locate_scored(competitor_text, segments, duration_secs).map(|(range, _, _)| range)
}

/// 同 `locate_in_session`，额外返回 (粗定位锚点得分, 整段相似度)。
/// 在多个场次之间比较哪一场更像时用整段相似度：锚点在复述的常用句上常常满分，区分不了
pub fn locate_scored(
    competitor_text: &str,
    segments: &[(f64, f64, String)],
    duration_secs: f64,
) -> Option<(LocatedRange, f64, f64)> {
    let needle = normalize_for_match(competitor_text);
    if needle.len() < 8 || segments.is_empty() {
        return None;
    }

    let normalized: Vec<Vec<char>> = segments
        .iter()
        .map(|(_, _, t)| normalize_for_match(t))
        .collect();

    // 第 1 步：短锚点粗定位。锚点短，对识别噪声和重复词不敏感，
    // 用来回答「是不是本场的内容、大概在哪」。
    // 每个起点段的最高锚点分
    let mut by_start: Vec<f64> = vec![0.0; segments.len()];
    for anchor in split_anchors(&needle) {
        if anchor.len() < 12 {
            continue;
        }
        for start_idx in 0..segments.len() {
            let mut joined: Vec<char> = Vec::new();
            let window_end = segments[start_idx].0 + WIN_SECS;
            for end_idx in start_idx..segments.len() {
                if segments[end_idx].1 > window_end {
                    break;
                }
                joined.extend_from_slice(&normalized[end_idx]);
                if joined.len() < anchor.len() {
                    continue;
                }
                if joined.len() > anchor.len() * 3 {
                    break;
                }
                let score = dice(ordered_hits(&anchor, &joined), anchor.len() + joined.len());
                if score > by_start[start_idx] {
                    by_start[start_idx] = score;
                }
            }
        }
    }

    // 过线的位置按锚点分从高到低，取前 TOP_HITS 个相隔超过竞品时长的
    let gap = if duration_secs > 0.0 { duration_secs.max(WIN_SECS) } else { WIN_SECS };
    let mut order: Vec<usize> = (0..segments.len()).filter(|&i| by_start[i] >= LOCATE_THRESHOLD).collect();
    order.sort_by(|&a, &b| by_start[b].partial_cmp(&by_start[a]).unwrap_or(std::cmp::Ordering::Equal));
    let mut hits: Vec<usize> = Vec::new();
    for i in order {
        if hits.iter().all(|&h| (segments[h].0 - segments[i].0).abs() > gap) {
            hits.push(i);
            if hits.len() == TOP_HITS {
                break;
            }
        }
    }
    hits.first()?;

    // 第 2 步：以各命中点为起点，按竞品视频时长定窗口，取整段相似度最高的。
    // 竞品切的是连续一段，时长就是被切内容的准确长度，比按字数估算可靠。
    let (score, (lo, hi, span)) = hits
        .iter()
        .map(|&h| (by_start[h], expand_to_span(&needle, &normalized, segments, h, duration_secs, gap)))
        .max_by(|a, b| a.1 .2.partial_cmp(&b.1 .2).unwrap_or(std::cmp::Ordering::Equal))?;
    if span < SPAN_THRESHOLD {
        return None;
    }

    Some((LocatedRange {
        start: segments[lo].0,
        end: segments[hi].1,
        text: segments[lo..=hi]
            .iter()
            .map(|(_, _, t)| t.as_str())
            .collect::<Vec<_>>()
            .join(" "),
    }, score, span))
}

/// 从命中点附近找出「时长最接近竞品、内容顺序也对得上」的区间。
///
/// 用 LCS 而不是多重集重合打分：本场同一话题会反复提（「约谁玩什么游戏」
/// 一场直播能说十几遍），按字符池重合打分时，话题相关但内容不同的片段
/// 也能拿到高分，实测错误区间的 bag 得分反而高于正确区间。LCS 要求字符
/// 按顺序出现，能把「聊了同一件事」和「就是这一句」区分开。
///
/// 搜索边界按**时长**而不是段数：本场段落长度差异极大（中位 8 字、最长
/// 28 字），固定分段数在段落密集时覆盖的秒数不够，会产生一个只有几秒的
/// 定位结果，交并比必然为 0。
fn expand_to_span(
    needle: &[char],
    normalized: &[Vec<char>],
    segments: &[(f64, f64, String)],
    hit_idx: usize,
    duration_secs: f64,
    forward_secs: f64,
) -> (usize, usize, f64) {
    // 窗口时长：有竞品视频时长就用它，否则按字数估算（约 5 字/秒）。
    // 上限 1800s：候选数随时长线性增长、每候选的 bag 又随窗口线性增长，
    // 整体接近平方。实测 3 小时的竞品单条要 200 秒以上，远超合理范围。
    // 竞品切片通常是分钟级，超长视频按上限截断即可。
    const MAX_TARGET_SECS: f64 = 1800.0;
    let target_secs = if duration_secs > 0.0 {
        duration_secs.min(MAX_TARGET_SECS)
    } else {
        (needle.len() as f64 / 5.0).clamp(5.0, MAX_TARGET_SECS)
    };
    // 允许 ±25% 浮动：切片有淡入淡出、竞品也可能多留几秒头尾
    let min_secs = target_secs * 0.75;
    let max_secs = target_secs * 1.25;

    // 起点向前回溯：回溯超过窗口上限就停，不预设段数；
    // 也向后看到与其他命中点的间隔（forward_secs）：锚点可能命中竞品开头之前的同句复述，
    // 而这段距离内的其他命中点已被去重，只能靠这里覆盖
    let mut lo_bound = hit_idx;
    while lo_bound > 0 && segments[hit_idx].0 - segments[lo_bound - 1].0 <= max_secs {
        lo_bound -= 1;
    }
    let mut hi_start = hit_idx;
    while hi_start + 1 < segments.len() && segments[hi_start + 1].0 - segments[hit_idx].0 <= forward_secs {
        hi_start += 1;
    }

    // 候选生成：对命中点附近所有满足时长约束的区间，先算代价低的
    // 「多重集重合」分（bag）作为 LCS 分的上界，留给后面做分支定界。
    struct Cand {
        bag: f64,
        start: usize,
        end: usize,
    }
    let mut cands: Vec<Cand> = Vec::new();
    // 字符池复用：逐候选分配 128KB 会让预筛本身成为瓶颈
    let mut pool = vec![0u16; 0x10000];
    for start in lo_bound..=hi_start {
        // 增量拼接：joined 在 end 循环外声明，每轮只追加一段
        let mut joined: Vec<char> = Vec::new();
        for end in start..segments.len() {
            joined.extend_from_slice(&normalized[end]);
            let span = segments[end].1 - segments[start].0;
            if span > max_secs {
                break;
            }
            if span < min_secs {
                continue;
            }
            let bag = dice(
                bag_hits_reuse(needle, &joined, &mut pool),
                needle.len() + joined.len(),
            );
            cands.push(Cand { bag, start, end });
        }
    }

    // 按 bag 降序逐个精算，上界追平当前最优即可停——精确，不是近似截断。
    //
    // 依据：LCS(a,b) ≤ bag_hits(a,b)，bag 是同一候选 LCS 分的严格上界。
    // 所以按 bag 降序扫描时，一旦 `cand.bag <= best_score`，后面所有候选
    // 的 LCS 分都不可能超过已有最优，可以安全 break。
    //
    // 注意不能用「取 bag 前 K 个」代替：上界只保证最优候选自己的 bag 分
    // 不低，不保证它能排进前 K（同分时排序会退化成按区间顺序截断）。
    cands.sort_by(|a, b| b.bag.partial_cmp(&a.bag).unwrap_or(std::cmp::Ordering::Equal));

    let mut best: Option<(f64, usize, usize)> = None;
    // LCS 的 DP 缓冲区跨候选复用，避免每个候选重新分配
    let mut lcs_prev: Vec<u16> = Vec::new();
    let mut lcs_cur: Vec<u16> = Vec::new();
    let mut joined_buf: Vec<char> = Vec::new();

    for cand in cands.iter() {
        if let Some((best_score, _, _)) = best {
            if cand.bag <= best_score {
                break;
            }
        }
        joined_buf.clear();
        for i in cand.start..=cand.end {
            joined_buf.extend_from_slice(&normalized[i]);
        }
        let hits = lcs_len(needle, &joined_buf, &mut lcs_prev, &mut lcs_cur);
        let score = dice(hits, needle.len() + joined_buf.len());
        if best.map(|(s, _, _)| score > s).unwrap_or(true) {
            best = Some((score, cand.start, cand.end));
        }
    }

    // 极端情况下（时长约束下没有任何候选）退化为单段
    match best {
        Some((score, s, e)) => (s, e, score),
        None => {
            let hits = lcs_len(needle, &normalized[hit_idx], &mut lcs_prev, &mut lcs_cur);
            (hit_idx, hit_idx, dice(hits, needle.len() + normalized[hit_idx].len()))
        }
    }
}

/// 最长公共子序列长度（滚动数组，O(len_a × len_b) 时间、O(len_b) 空间）。
///
/// 要求字符按顺序出现，比多重集重合更能区分「聊了同一话题」和
/// 「就是这一句」。
///
/// `prev`/`cur` 由调用方复用：每候选重新分配两个 Vec 在分支定界里要
/// 调用成百上千次，分配开销会盖过算法本身。用 u16 而不是 u32 —— LCS
/// 值不会超过短串长度（实测最长约 900 字），u16 足够，且数组小一半
/// 更容易留在 L1 缓存里。
fn lcs_len(a: &[char], b: &[char], prev: &mut Vec<u16>, cur: &mut Vec<u16>) -> usize {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    // 长边放外层、短边做滚动数组
    let (short, long) = if b.len() <= a.len() { (b, a) } else { (a, b) };
    let width = short.len() + 1;
    prev.clear();
    prev.resize(width, 0);
    cur.clear();
    cur.resize(width, 0);
    for &ca in long {
        cur[0] = 0;
        for (j, &cb) in short.iter().enumerate() {
            cur[j + 1] = if ca == cb {
                prev[j] + 1
            } else {
                prev[j + 1].max(cur[j])
            };
        }
        std::mem::swap(prev, cur);
    }
    prev[short.len()] as usize
}

/// 多重集重合（复用外部缓冲区版本）。
///
/// 数学上 LCS(a,b) ≤ bag_hits(a,b)，所以它能给出 LCS 分的上界，
/// 用于分支定界：按 bag 降序逐个算 LCS，上界追平当前最优即可停。
///
/// `pool` 由调用方复用，长度需为 0x10000（覆盖全部 BMP 字符），
/// 函数内部只负责把用过的位置清零，避免每次分配 128KB。
///
/// 非 BMP 字符（如 emoji）统一落到一个哨兵桶：ASR 文本里极少出现，
/// 但若直接跳过会破坏「bag ≥ LCS」的上界性质（跳过计数后 bag 可能
/// 小于真实 LCS），分支定界就会提前停止、漏掉正确候选。
fn bag_hits_reuse(needle: &[char], haystack: &[char], pool: &mut [u16]) -> usize {
    if needle.is_empty() || haystack.is_empty() {
        return 0;
    }
    // 哨兵桶放最后，所有非 BMP 字符共用一个计数位
    const BMP: usize = 0xFFFF;
    fn bucket_of(c: char) -> usize {
        let idx = c as usize;
        if idx < BMP {
            idx
        } else {
            BMP
        }
    }
    for &c in haystack {
        let idx = bucket_of(c);
        if pool[idx] < u16::MAX {
            pool[idx] += 1;
        }
    }
    let mut hits = 0;
    for &c in needle {
        let idx = bucket_of(c);
        if pool[idx] > 0 {
            pool[idx] -= 1;
            hits += 1;
        }
    }
    // 只清 haystack 里出现过的位置，比整块清零快得多
    for &c in haystack {
        pool[bucket_of(c)] = 0;
    }
    hits
}


/// 双向 Dice 系数：2×命中数 / 两段长度之和。
///
/// 命中数由保序匹配得出，两侧都参与分母，窗口里塞进无关内容会拉低得分。
fn dice(hits: usize, len_sum: usize) -> f64 {
    if len_sum == 0 {
        return 0.0;
    }
    2.0 * hits as f64 / len_sum as f64
}

/// 把竞品文本切成一批候选锚点。
///
/// 按固定步长遍历全文，避免只取几个固定比例位置时全部落在噪声段上的问题。
fn split_anchors(needle: &[char]) -> Vec<Vec<char>> {
    let len = needle.len();
    if len <= ANCHOR_LEN {
        return vec![needle.to_vec()];
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < len {
        let end = (pos + ANCHOR_LEN).min(len);
        // 末尾可能不足一个锚点，只要不太短就保留
        if end - pos >= ANCHOR_LEN / 2 {
            out.push(needle[pos..end].to_vec());
        }
        pos += ANCHOR_STRIDE;
    }
    out
}

/// 某条本地切片（用于对比）
#[derive(Clone, Debug)]
pub struct LocalClip {
    pub id: i64,
    pub title: String,
    pub start: f64,
    pub end: f64,
    /// 切片视频的本地路径
    pub file_path: String,
}

/// 找与给定区间交并比最高的本地切片
pub fn best_local_clip(range: (f64, f64), clips: &[LocalClip]) -> Option<(LocalClip, f64)> {
    clips
        .iter()
        .map(|clip| (clip.clone(), iou(range.0, range.1, clip.start, clip.end)))
        .filter(|(_, score)| *score > 0.0)
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
}

/// 判定覆盖档位
pub fn coverage_of(iou_value: f64) -> Coverage {
    if iou_value >= FULL_IOU {
        Coverage::Full
    } else if iou_value > 0.0 {
        Coverage::Part
    } else {
        Coverage::Zero
    }
}

/// 分层归因：判断未覆盖时问题出在哪一层。
///
/// `drops` 是本场切片时记下的「没出片」记录（见 highlight::ClipDrop），
/// 旧版切片没有这份记录时为 None。先看有没有转写，再看切分失败，
/// 再看被哪一步丢掉，都没有就是大模型切话题时没列出这段。
pub fn attribute_missing(
    range: (f64, f64),
    session_segments: &[(f64, f64, String)],
    drops: Option<&[crate::highlight::ClipDrop]>,
) -> (ReasonLayer, String) {
    let has_text = session_segments
        .iter()
        .any(|(s, e, t)| *e > range.0 && *s < range.1 && !t.trim().is_empty());
    if !has_text {
        return (
            ReasonLayer::AsrMissing,
            "该时段转写为空（可能被背景音盖过人声），没有文本可送大模型，提示词无法解决".into(),
        );
    }
    let Some(drops) = drops else {
        return (
            ReasonLayer::Candidate,
            "本场切片没有为这段出片（没有丢弃记录：旧版切片或没走大模型，用大模型重跑切片后可细分原因）".into(),
        );
    };
    // 与竞品区间重叠最多的那条记录；整块切分失败的记录覆盖 15 分钟，
    // 相邻块重叠处另一块给出的具体记录更说明问题，优先用具体记录
    let overlap = |d: &&crate::highlight::ClipDrop| (d.end.min(range.1) - d.start.max(range.0)).max(0.0);
    let best_of = |failed: bool| {
        drops
            .iter()
            .filter(|d| (d.stage == "chunk_failed") == failed && overlap(d) > 0.0)
            .max_by(|a, b| overlap(a).partial_cmp(&overlap(b)).unwrap_or(std::cmp::Ordering::Equal))
    };
    let hit = best_of(false).or_else(|| best_of(true));
    let title = |d: &crate::highlight::ClipDrop| if d.title.is_empty() { String::new() } else { format!("「{}」", d.title) };
    match hit {
        Some(d) if d.stage == "chunk_failed" => (
            ReasonLayer::Candidate,
            format!("这段转写当时大模型切分失败（{}），没有切片；属于网关或限流问题，不是提示词问题，重跑切片即可", d.reason),
        ),
        Some(d) if d.stage == "refine_drop" => (
            ReasonLayer::Rule,
            format!("大模型列成了话题{}，但精修判定不值得切：{}", title(d), d.reason),
        ),
        Some(d) if d.stage == "low_streamer" => (
            ReasonLayer::Speaker,
            format!("大模型列成了话题{}，但{}，低于出片下限", title(d), d.reason),
        ),
        Some(d) => (
            ReasonLayer::Rule,
            format!("大模型列成了话题{}，但时长太短被丢弃", title(d)),
        ),
        None => (
            ReasonLayer::Candidate,
            "大模型切话题时没有把这段列出来，说明话题切分规则与竞品判断不一致".into(),
        ),
    }
}

/// 按归因层级生成优化建议。第 3 层无提示词可改，返回空。
pub fn suggestions_for(
    layer: &ReasonLayer,
    competitor_dur: f64,
    full_mine: f64,
) -> Vec<String> {
    match layer {
        ReasonLayer::Candidate => vec![
            "对照 BASE_RULES，找出把这类内容判为不值得切的条目（如短回应、原片为主、平淡闲聊）；原因是切分失败的重跑切片即可，不用改提示词".into(),
        ],
        ReasonLayer::Rule => vec![
            "对照 BASE_RULES / REFINE_RULES，找出与竞品判断冲突的条目".into(),
            "常见冲突：对「主播只回应一两句」判死，而竞品认为这种短互动也值得切".into(),
        ],
        ReasonLayer::AsrMissing => Vec::new(),
        ReasonLayer::Speaker => vec![
            "检查声纹阈值是否过严，或这类看番、听歌反应是否该放宽主播占比下限".into(),
        ],
    }
    .into_iter()
    .chain(if (competitor_dur - full_mine).abs() > 3.0 && full_mine > 0.0 {
        vec![format!(
            "时长差异 {:.1} 秒：竞品 {:.1}s vs 你的 {:.1}s，可在 REFINE_RULES 里校准起止判断",
            (competitor_dur - full_mine).abs(),
            competitor_dur,
            full_mine
        )]
    } else {
        Vec::new()
    })
    .collect()
}

/// 从数据库读某场次的本地切片
pub fn load_local_clips(db: &Db, task_id: i64) -> Result<Vec<LocalClip>, String> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, COALESCE(titles, ''), start_offset, end_offset, COALESCE(file_path, '') \
             FROM live_clip_item WHERE task_id = ?1 AND status = 'SUCCESS' ORDER BY start_offset",
        )?;
        let rows = stmt.query_map([task_id], |row| {
            let titles: String = row.get(1)?;
            let title = serde_json::from_str::<Vec<String>>(&titles)
                .ok()
                .and_then(|items| items.first().cloned())
                .unwrap_or_default();
            Ok(LocalClip {
                id: row.get(0)?,
                title,
                start: row.get(2)?,
                end: row.get(3)?,
                file_path: row.get(4)?,
            })
        })?;
        rows.collect()
    })
    .map_err(|err| format!("读取本地切片失败: {}", err))
}

/// 从本场 ASR 缓存里读出段落 (start, end, text)
pub fn session_segments(pass: &Value) -> Vec<(f64, f64, String)> {
    pass.get("segments")
        .and_then(|s| s.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let start = item.get("start")?.as_f64()?;
                    let end = item.get("end")?.as_f64()?;
                    let text = item
                        .get("zh_text")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .or_else(|| item.get("text")?.as_str())
                        .unwrap_or("")
                        .to_string();
                    Some((start, end, text))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iou_basics() {
        assert!((iou(0.0, 10.0, 0.0, 10.0) - 1.0).abs() < 1e-9);
        assert!((iou(0.0, 10.0, 5.0, 15.0) - 1.0 / 3.0).abs() < 1e-6);
        assert_eq!(iou(0.0, 10.0, 20.0, 30.0), 0.0);
        assert_eq!(iou(10.0, 20.0, 0.0, 10.0), 0.0, "端点相接不算重叠");
    }

    #[test]
    fn coverage_levels() {
        assert_eq!(coverage_of(0.92), Coverage::Full);
        assert_eq!(coverage_of(0.50), Coverage::Full);
        assert_eq!(coverage_of(0.41), Coverage::Part);
        assert_eq!(coverage_of(0.0), Coverage::Zero);
    }

    #[test]
    fn ordered_coverage_tolerates_extra_words() {
        let needle = normalize_for_match("奶姐毒奶中科大考研");
        let hay = normalize_for_match("对，奶姐这次又毒奶了中科大考研的事");
        assert!(ordered_coverage(&needle, &hay) > 0.9, "插入词不应大幅降低覆盖率");

        let unrelated = normalize_for_match("今天天气不错适合出门");
        assert!(ordered_coverage(&needle, &unrelated) < 0.5);
    }

    #[test]
    fn locates_competitor_text_in_session() {
        let segments = vec![
            (10.0, 15.0, "今天我们来聊点别的".to_string()),
            (100.0, 110.0, "奶姐毒奶中科大考研你包考不上的别考了".to_string()),
            (110.0, 120.0, "这话说出去就收不回来了".to_string()),
            (200.0, 210.0, "完全无关的内容".to_string()),
        ];
        let located = locate_in_session("奶姐毒奶中科大考研，你包考不上的别考了", &segments, 20.0)
            .expect("应能定位");
        assert!((located.start - 100.0).abs() < 1e-6);
        assert!(located.end >= 110.0);
    }

    /// 竞品 ASR 常把一句话识别成重复好几遍（「我已经我已经我已经」），
    /// 单向覆盖率会被这些重复词拖到阈值以下。用双向 Dice 才判得出来。
    #[test]
    fn locates_text_with_repeated_asr_noise() {
        let segments = vec![
            (0.0, 5.0, "好的谢谢你".to_string()),
            (100.0, 106.0, "太好听了我已经我已经我已经摇起来了".to_string()),
            (106.0, 110.0, "太享受了".to_string()),
            (300.0, 305.0, "毫不相关的一句话".to_string()),
        ];
        let competitor = "听了我已经我已经我已经我已经我已经摇起来了我已经 太享受了";
        let located = locate_in_session(competitor, &segments, 15.0).expect("重复词不该导致失败");
        assert!((located.start - 100.0).abs() < 1e-6, "应定位到 100s 那段");
    }

    /// 定位区间的长度要接近竞品视频时长。
    ///
    /// 短锚点只能回答「在哪」，回答不了「多长」。若不按时长扩展窗口，
    /// 竞品 100 秒只定位出几秒，交并比必然为 0，覆盖判定全部失真。
    #[test]
    fn located_span_matches_competitor_duration() {
        // 60 段、每段 2 秒、共 120 秒的连续内容
        let segments: Vec<(f64, f64, String)> = (0..60)
            .map(|i| {
                let start = i as f64 * 2.0;
                (start, start + 2.0, format!("第{}句话这里有点内容", i))
            })
            .collect();
        let competitor: String = segments.iter().map(|(_, _, t)| t.as_str()).collect::<Vec<_>>().join("");

        let located = locate_in_session(&competitor, &segments, 120.0).expect("应能定位");
        let span = located.end - located.start;
        assert!(
            (span - 120.0).abs() < 24.0,
            "定位区间应接近竞品时长 120s，实际 {span}s"
        );
    }


    #[test]
    fn returns_none_when_content_absent() {
        let segments = vec![
            (10.0, 15.0, "今天我们来聊点别的".to_string()),
            (100.0, 105.0, "随便说点什么".to_string()),
        ];
        // 用足够长的文本，确保不是「太短产不出锚点」而是「内容确实不存在」
        let absent = "奶姐毒奶中科大考研你包考不上的别考了赶紧去复读吧";
        assert!(absent.chars().count() > 20, "测试文本要够长才有区分力");
        assert!(locate_in_session(absent, &segments, 20.0).is_none());
    }

    #[test]
    fn best_local_clip_picks_highest_overlap() {
        let clips = vec![
            LocalClip { id: 1, title: "A".into(), start: 0.0, end: 30.0, file_path: String::new() },
            LocalClip { id: 2, title: "B".into(), start: 100.0, end: 160.0, file_path: String::new() },
            LocalClip { id: 3, title: "C".into(), start: 500.0, end: 510.0, file_path: String::new() },
        ];
        let (clip, score) = best_local_clip((105.0, 155.0), &clips).unwrap();
        assert_eq!(clip.id, 2);
        assert!(score > 0.8);
    }

    #[test]
    fn attribution_prefers_asr_missing_first() {
        let segments = vec![(100.0, 110.0, "".to_string())];
        let (layer, msg) = attribute_missing((100.0, 110.0), &segments, Some(&[]));
        assert_eq!(layer, ReasonLayer::AsrMissing);
        assert!(msg.contains("转写为空"));
    }

    fn drop_rec(start: f64, end: f64, stage: &str) -> crate::highlight::ClipDrop {
        crate::highlight::ClipDrop { start, end, stage: stage.into(), title: "话题".into(), reason: "原因".into() }
    }

    #[test]
    fn attribution_without_drop_record_is_topic_miss() {
        let segments = vec![(100.0, 110.0, "有文本".to_string())];
        let (layer, msg) = attribute_missing((100.0, 110.0), &segments, Some(&[drop_rec(300.0, 320.0, "refine_drop")]));
        assert_eq!(layer, ReasonLayer::Candidate);
        assert!(msg.contains("没有把这段列出来"));
        let (_, msg) = attribute_missing((100.0, 110.0), &segments, None);
        assert!(msg.contains("没有丢弃记录"));
    }

    #[test]
    fn attribution_picks_most_overlapping_drop() {
        let segments = vec![(100.0, 160.0, "有文本".to_string())];
        let drops = [drop_rec(90.0, 105.0, "low_streamer"), drop_rec(110.0, 170.0, "refine_drop")];
        let (layer, msg) = attribute_missing((100.0, 160.0), &segments, Some(&drops));
        assert_eq!(layer, ReasonLayer::Rule);
        assert!(msg.contains("精修判定不值得切"));
        let (layer, _) = attribute_missing((100.0, 160.0), &segments, Some(&[drop_rec(0.0, 900.0, "chunk_failed")]));
        assert_eq!(layer, ReasonLayer::Candidate);
        // 相邻块重叠处：整块失败的记录覆盖更多，但另一块给出的具体记录优先
        let mixed = [drop_rec(0.0, 900.0, "chunk_failed"), drop_rec(130.0, 150.0, "refine_drop")];
        let (layer, _) = attribute_missing((100.0, 160.0), &segments, Some(&mixed));
        assert_eq!(layer, ReasonLayer::Rule);
    }

    #[test]
    fn no_suggestions_for_asr_missing() {
        let tips = suggestions_for(&ReasonLayer::AsrMissing, 60.0, 0.0);
        assert!(tips.is_empty(), "ASR 缺失属于识别问题，不该给提示词建议");
    }

    #[test]
    fn duration_gap_generates_tip() {
        let tips = suggestions_for(&ReasonLayer::Rule, 55.4, 28.1);
        assert!(tips.iter().any(|t| t.contains("时长差异")));
    }
}
