//! Reaction 模式：识别主播在直播里观看动漫、电影、剧集、节目等视频内容的区间，按作品与集数切分，
//! 评阅后由前端直接调用投稿（新建或追加分P），不渲染字幕。
//!
//! 识别分两步：
//! 1. 画面：只解码录播关键帧，缩成 64x36 灰度图，算相邻关键帧之间画面变化的面积占比。
//!    主播看视频时内容铺满画面、整屏在动；聊天时只有头像和弹幕在动。得到候选观看块。
//! 2. 大模型：把候选块按分钟列出画面活跃度、主播/片中人声、音乐、台词摘录与弹幕关键词，
//!    让模型判断是不是在看视频、看的是什么作品、按集切分。没有大模型或转写时每个观看块整段输出。

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, OnceLock};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use super::asr::{AsrSegment, FullPass};
use super::danmaku::{self, DanmakuEvent, DanmakuKind, DanmakuSource};
use super::{blocking, llm, settings, transcribe_session, ClipContext};
use crate::commands::anchor::{load_record_segments, normalize_segments_for_analysis, resolve_clips_dir, LiveRecordSegment};
use crate::db::Db;
use crate::utils::{append_log, apply_no_window, now_rfc3339};

const VISUAL_CACHE_VERSION: &str = "v1";
/// 相邻关键帧灰度差超过该值的像素算"在动"
const PIXEL_DIFF: i16 = 12;
/// 活跃度平滑窗口（秒）
const SMOOTH_SECS: f64 = 60.0;
/// 观看判定阈值：整场低位基线加 BASELINE_MARGIN，限制在 [MIN_ACTIVE, MAX_ACTIVE]。
/// 上限防止整场大部分时间都在看视频时基线被抬高、把画面较静的片段判成没在看
const MIN_ACTIVE: f64 = 0.40;
const MAX_ACTIVE: f64 = 0.50;
const BASELINE_MARGIN: f64 = 0.20;
/// 中途暂停聊天不超过该时长时并回同一观看块
const GAP_MERGE_SECS: f64 = 600.0;
/// 短于该时长的观看块忽略（切屏看一眼弹幕、短视频）
const MIN_BLOCK_SECS: f64 = 300.0;
/// 交给大模型时观看块前后各多给的秒数，便于模型看清起止
const LLM_MARGIN_SECS: f64 = 180.0;
/// 单次请求最多的分钟行数，更长的块分批
const LLM_MAX_LINES: usize = 240;
/// 边界吸附的搜索半径（秒）
const SNAP_SECS: f64 = 120.0;

static QUEUE: OnceLock<UnboundedSender<i64>> = OnceLock::new();

/// 启动 Reaction 任务队列，把上次未完成的任务重新入队
pub fn start(ctx: Arc<ClipContext>) {
    let (tx, mut rx) = unbounded_channel::<i64>();
    let _ = QUEUE.set(tx);
    let worker = Arc::clone(&ctx);
    tauri::async_runtime::spawn(async move {
        while let Some(task_id) = rx.recv().await {
            run_guarded(&worker, task_id).await;
        }
    });
    let pending: Vec<i64> = ctx
        .db
        .with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT id FROM reaction_task WHERE status IN ('QUEUED', 'RUNNING') ORDER BY id")?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            rows.collect()
        })
        .unwrap_or_default();
    for id in pending {
        enqueue(id);
    }
}

fn enqueue(task_id: i64) {
    if let Some(tx) = QUEUE.get() {
        let _ = tx.send(task_id);
    }
}

/// 新建 Reaction 分析任务并入队；同一批录播已有排队或运行中的任务时直接复用
pub fn create_task(db: &Db, room_id: &str, record_ids: &[i64], trigger: &str, session_key: Option<&str>) -> Result<i64, String> {
    let ids_json = serde_json::to_string(record_ids).unwrap_or_else(|_| "[]".into());
    let active: Option<i64> = db
        .with_conn(|conn| {
            conn.query_row(
                "SELECT id FROM reaction_task WHERE room_id = ?1 AND record_ids = ?2 AND status IN ('QUEUED', 'RUNNING') ORDER BY id LIMIT 1",
                (room_id, &ids_json),
                |row| row.get(0),
            )
        })
        .ok();
    if let Some(id) = active {
        return Ok(id);
    }
    let now = now_rfc3339();
    let id = db
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO reaction_task (room_id, record_ids, session_key, trigger_type, status, stage, progress, create_time, update_time) \
                 VALUES (?1, ?2, ?3, ?4, 'QUEUED', 'QUEUED', 0, ?5, ?5)",
                (room_id, &ids_json, session_key, trigger, &now),
            )?;
            Ok(conn.last_insert_rowid())
        })
        .map_err(|e| format!("创建 Reaction 分析任务失败: {}", e))?;
    enqueue(id);
    Ok(id)
}

fn set_stage(db: &Db, task_id: i64, stage: &str, progress: f64) {
    let now = now_rfc3339();
    let _ = db.with_conn(|conn| {
        conn.execute(
            "UPDATE reaction_task SET status = 'RUNNING', stage = ?1, progress = ?2, update_time = ?3 WHERE id = ?4",
            (stage, (progress * 10.0).round() / 10.0, &now, task_id),
        )
    });
}

async fn run_guarded(ctx: &Arc<ClipContext>, task_id: i64) {
    // 与自动切片串行：两者都要整场解码与语音识别，同时跑会和录制抢 CPU
    let _guard = super::heavy_lock().lock().await;
    append_log(&ctx.app_log_path, &format!("reaction_task_start task_id={}", task_id));
    let result = run(ctx, task_id).await;
    let now = now_rfc3339();
    let (status, message) = match &result {
        Ok((_, warnings)) => ("COMPLETED", (!warnings.is_empty()).then(|| format!("提示：{}", warnings.join("；")))),
        Err(err) => ("FAILED", Some(err.clone())),
    };
    let _ = ctx.db.with_conn(|conn| {
        conn.execute(
            "UPDATE reaction_task SET status = ?1, error_message = ?2, stage = ?3, progress = ?4, update_time = ?5 WHERE id = ?6",
            (status, message.as_deref(), if status == "COMPLETED" { "DONE" } else { "FAILED" }, if status == "COMPLETED" { 100.0 } else { 0.0 }, &now, task_id),
        )
    });
    append_log(
        &ctx.app_log_path,
        &format!("reaction_task_end task_id={} status={} items={} msg={}", task_id, status, result.as_ref().map(|r| r.0).unwrap_or(0), message.unwrap_or_default()),
    );
}

/// 一个识别出的观看区间（场次时间轴秒数）
#[derive(Clone, Debug, PartialEq)]
pub struct Detected {
    pub start: f64,
    pub end: f64,
    pub category: String,
    pub work_title: String,
    pub season: String,
    pub episode: String,
    pub reason: String,
}

async fn run(ctx: &Arc<ClipContext>, task_id: i64) -> Result<(usize, Vec<String>), String> {
    let db = Arc::clone(&ctx.db);
    let (room_id, ids_json): (String, String) = db
        .with_conn(|conn| conn.query_row("SELECT room_id, record_ids FROM reaction_task WHERE id = ?1", [task_id], |r| Ok((r.get(0)?, r.get(1)?))))
        .map_err(|e| format!("读取 Reaction 任务失败: {}", e))?;
    let record_ids: Vec<i64> = serde_json::from_str(&ids_json).unwrap_or_default();
    set_stage(&db, task_id, "PREPARE", 0.0);
    let cfg = settings::load(&db);
    let mut warnings: Vec<String> = Vec::new();

    let segs: Vec<LiveRecordSegment> = {
        let (db, room, ids, log) = (Arc::clone(&db), room_id.clone(), record_ids.clone(), Arc::clone(&ctx.app_log_path));
        blocking(move || Ok(normalize_segments_for_analysis(load_record_segments(&db, &room, &ids)?, Some(log.as_path())))).await?
    };
    if segs.is_empty() {
        return Err("未找到录播文件".into());
    }
    let base_time = segs.iter().map(|s| s.start_time).min().unwrap();
    let session_secs = segs.iter().map(|s| s.offset_end).max().unwrap_or(0) as f64;
    let clips_dir = resolve_clips_dir(&segs[0].file_path)?;
    let ids_key = record_ids.iter().map(|i| i.to_string()).collect::<Vec<_>>().join("-");

    // 1. 画面活跃度（带缓存）
    set_stage(&db, task_id, "VISUAL", 1.0);
    let samples = {
        let cache = clips_dir.join(".cache").join(format!("visual_{}_{}.json", VISUAL_CACHE_VERSION, ids_key));
        let files: Vec<(String, f64)> = segs.iter().map(|s| (s.file_path.clone(), s.offset_start as f64)).collect();
        let (db2, total) = (Arc::clone(&db), files.len().max(1));
        blocking(move || {
            if let Some(cached) = std::fs::read(&cache).ok().and_then(|b| serde_json::from_slice::<Vec<(f64, f64)>>(&b).ok()) {
                return Ok((cached, Vec::new()));
            }
            let mut all = Vec::new();
            let mut failed = Vec::new();
            for (idx, (path, offset)) in files.iter().enumerate() {
                // 单个录播文件解析失败（没有视频流、文件损坏）时跳过，不影响其余分段
                match keyframe_activity(path) {
                    Ok(list) => all.extend(list.into_iter().map(|(t, a)| (t + offset, a))),
                    Err(err) => failed.push(format!("{}：{}", Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), err)),
                }
                set_stage(&db2, task_id, "VISUAL", 1.0 + 29.0 * (idx + 1) as f64 / total as f64);
            }
            if all.is_empty() {
                return Err(format!("录播画面解析失败：{}", failed.join("；")));
            }
            // 有文件失败时不写缓存，下次识别重新尝试
            if failed.is_empty() {
                if let Some(parent) = cache.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&cache, serde_json::to_vec(&all).unwrap_or_default());
            }
            Ok((all, failed))
        })
        .await?
    };
    let (samples, failed_files) = samples;
    if !failed_files.is_empty() {
        warnings.push(format!("{} 个录播文件画面解析失败已跳过", failed_files.len()));
        append_log(&ctx.app_log_path, &format!("reaction_visual_skip task_id={} files={}", task_id, failed_files.join(" | ")));
    }
    let smooth = smooth_activity(&samples);
    let threshold = activity_threshold(&smooth);
    let blocks = watch_blocks(&smooth, threshold);
    append_log(
        &ctx.app_log_path,
        &format!("reaction_visual task_id={} samples={} threshold={:.2} blocks={:?}", task_id, samples.len(), threshold, blocks.iter().map(|(a, b)| format!("{:.0}-{:.0}", a, b)).collect::<Vec<_>>()),
    );

    // 检测门槛：画面上没有持续的观看段，说明这场没做 Reaction，直接结束，不再跑语音识别和大模型
    if blocks.is_empty() {
        warnings.push("未检测到主播观看视频内容，已跳过语音识别与 AI 判断；如有遗漏可在评阅页手动添加".into());
        return Ok((0, warnings));
    }

    let room_title = record_ids
        .first()
        .and_then(|id| db.with_conn(|c| c.query_row("SELECT title FROM live_record_task WHERE id = ?1", [id], |r| r.get::<_, Option<String>>(0))).ok().flatten())
        .unwrap_or_default();
    let fallback = |a: f64, b: f64| Detected {
        start: a,
        end: b,
        category: "video".into(),
        work_title: work_from_room_title(&room_title),
        season: String::new(),
        episode: String::new(),
        reason: "按画面识别的观看区间（未经大模型判断）".into(),
    };

    let mut detected: Vec<Detected> = Vec::new();
    {
        // 2. 转写：与自动切片共用同一份 ASR / 声纹缓存，并由 heavy_lock 串行，同一场不会识别两遍
        let progress_db = Arc::clone(&db);
        let (pass, _) = transcribe_session(
            ctx,
            &cfg,
            &segs,
            &record_ids,
            &room_id,
            &clips_dir,
            session_secs,
            &format!("reaction_task_id={}", task_id),
            &mut warnings,
            Arc::new(move |stage: &str, pct: f64| set_stage(&progress_db, task_id, stage, 30.0 + pct * 0.5)),
        )
        .await?;

        let mode = if cfg.llm.is_configured() && pass.is_some() {
            if cfg.llm.structured_output == "auto" {
                let t = llm::test_connection(&cfg.llm).await;
                if !t.ok {
                    warnings.push(format!("大模型不可用（{}），已按画面整段输出", t.message.chars().take(80).collect::<String>()));
                }
                t.ok.then_some(t.mode)
            } else {
                Some(cfg.llm.structured_output.clone())
            }
        } else {
            if !cfg.llm.is_configured() {
                warnings.push("未配置大模型，已按画面整段输出，作品名与集数需手动填写".into());
            } else {
                warnings.push("没有可用的语音识别结果，已按画面整段输出".into());
            }
            None
        };

        match (mode, pass) {
            (Some(mode), Some(pass)) => {
                set_stage(&db, task_id, "AI", 85.0);
                let sources: Vec<DanmakuSource> = segs.iter().map(|s| DanmakuSource { video_path: &s.file_path, offset_start: s.offset_start as f64 }).collect();
                let (events, _) = danmaku::load_events(&sources, base_time);
                let session_day = base_time.with_timezone(&chrono::Local).format("%Y%m%d").to_string();
                let works = watch_history(&db, &room_id, &session_day, base_time, task_id);
                // 诊断：每段的逐分钟信号、模型原始输出与吸附后的结果，写到缓存目录，便于排查分集不准
                let mut debug = Vec::new();
                for (a, b) in &blocks {
                    let from = (a - LLM_MARGIN_SECS).max(0.0);
                    let to = (b + LLM_MARGIN_SECS).min(session_secs);
                    let minutes = minute_lines(&smooth, &pass, &events, from, to);
                    let mut block_items = Vec::new();
                    let mut failed = false;
                    for chunk in minutes.chunks(LLM_MAX_LINES) {
                        match label_chunk(&cfg.llm, &mode, &room_title, &works, chunk).await {
                            Ok(items) => block_items.extend(items),
                            Err(err) => {
                                append_log(&ctx.app_log_path, &format!("reaction_llm_fail task_id={} block={:.0}-{:.0} err={}", task_id, a, b, err));
                                failed = true;
                                break;
                            }
                        }
                    }
                    if failed {
                        warnings.push(format!("{}~{} 的大模型判断失败，已按画面整段输出", hms(*a), hms(*b)));
                        detected.push(fallback(*a, *b));
                        continue;
                    }
                    let merged = merge_same_episode(block_items);
                    let mut refine_notes = Vec::new();
                    // 非番剧/剧集（UP 主视频、综艺等）：通读逐句字幕重新分段，分界由字幕定，后面不再精修
                    let (mut merged, fixed) = segment_by_transcript(&cfg.llm, &mode, &pass, &works, merged, &mut refine_notes).await;
                    // 分集点精修：分钟级的分界再按逐句台词和黑屏定到具体一句
                    for i in 1..merged.len() {
                        if merged[i].start - merged[i - 1].end > 60.0 || fixed[i] {
                            continue;
                        }
                        let guess = (merged[i].start + merged[i - 1].end) / 2.0;
                        // 优先吸附到分钟级分界附近最近的一段黑屏（片尾预告与下一集之间通常有几秒纯黑）
                        // 黑屏只对番剧、剧集有意义（片尾预告和下一集之间有纯黑）；UP 主视频内部转场黑屏很多，只按台词判断
                        let episodic = matches!(merged[i].category.as_str(), "anime" | "tv");
                        let black = if episodic {
                            let (segs2, lo, hi) = (segs.clone(), guess - BLACK_WINDOW, guess + BLACK_WINDOW);
                            blocking(move || Ok(black_runs(&segs2, lo, hi))).await.unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                        let black: Vec<(f64, f64)> = black.into_iter().filter(|(a, _)| *a > merged[i - 1].start + 60.0 && *a < merged[i].end - 60.0).collect();
                        let cands = black.iter().map(|(a, b)| format!("{}({:.1}s)", hms(*a), b - a)).collect::<Vec<_>>().join(",");
                        // 实测让模型在多段黑屏里挑反而更差（会被预告里的黑场带偏），直接取离分钟级分界最近的黑屏
                        if let Some(&(at, end)) = black.iter().min_by(|x, y| (x.0 - guess).abs().partial_cmp(&(y.0 - guess).abs()).unwrap_or(std::cmp::Ordering::Equal)) {
                            refine_notes.push(format!("{} -> {} 最近黑屏 {:.1}s；候选 {}", hms(guess), hms(at), end - at, cands));
                            merged[i - 1].end = at;
                            merged[i].start = at;
                            continue;
                        }
                        // 没有黑屏（UP 主视频等）时按台词定到具体一句；有多段黑屏时让模型结合台词从黑屏里选
                        let label = |d: &Detected| format!("《{}》{} {}", d.work_title, d.season, d.episode);
                        let nearest = black.iter().map(|(a, _)| *a).min_by(|x, y| (x - guess).abs().partial_cmp(&(y - guess).abs()).unwrap_or(std::cmp::Ordering::Equal));
                        let refined = refine_boundary(&cfg.llm, &mode, &pass, &samples, &black, guess, &label(&merged[i - 1]), &label(&merged[i])).await;
                        let refined = match (refined, nearest) {
                            (Ok(None), Some(at)) => Ok(Some((at, format!("模型未选出，取最近的黑屏；候选 {}", cands)))),
                            (Err(err), Some(at)) => Ok(Some((at, format!("模型调用失败（{}），取最近的黑屏；候选 {}", err, cands)))),
                            (Ok(Some((at, why))), _) if !black.is_empty() => Ok(Some((at, format!("{}；候选 {}", why, cands)))),
                            (other, _) => other,
                        };
                        match refined {
                            Ok(Some((at, why))) if at > merged[i - 1].start + 60.0 && at < merged[i].end - 60.0 => {
                                refine_notes.push(format!("{} -> {} {}", hms(guess), hms(at), why));
                                merged[i - 1].end = at;
                                merged[i].start = at;
                            }
                            Ok(_) => refine_notes.push(format!("{} 保持", hms(guess))),
                            Err(err) => refine_notes.push(format!("{} 精修失败：{}", hms(guess), err)),
                        }
                    }
                    let raw: Vec<String> = merged.iter().map(|d| format!("{}~{} {} {}", hms(d.start), hms(d.end), d.work_title, d.episode)).collect();
                    let speech: Vec<(f64, f64)> = pass.segments.iter().filter(|x| !x.is_streamer() && !x.text.trim().is_empty()).map(|x| (x.start, x.end)).collect();
                    let finals = finalize_items(merged, &smooth, threshold, &speech, from, to);
                    debug.push(json!({
                        "block": format!("{}~{}", hms(*a), hms(*b)),
                        "history": works.clone(),
                        "lines": minutes.iter().map(|l| l.text.clone()).collect::<Vec<_>>(),
                        "llm": raw,
                        "refine": refine_notes,
                        "final": finals.iter().map(|d| format!("{}~{} {} {} | {}", hms(d.start), hms(d.end), d.work_title, d.episode, d.reason)).collect::<Vec<_>>(),
                    }));
                    detected.extend(finals);
                }
                let _ = std::fs::write(clips_dir.join(".cache").join(format!("reaction_debug_{}.json", task_id)), serde_json::to_vec_pretty(&debug).unwrap_or_default());
            }
            _ => detected.extend(blocks.iter().map(|(a, b)| fallback(*a, *b))),
        }
    }
    if detected.is_empty() {
        warnings.push("没有识别到观看视频内容的区间，可在评阅页手动添加".into());
    }

    let now = now_rfc3339();
    db.with_conn_mut(|conn| {
        let tx = conn.transaction()?;
        for d in &detected {
            tx.execute(
                "INSERT INTO reaction_item (task_id, room_id, start_offset, end_offset, category, work_title, season, episode, reason, status, create_time, update_time) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'PENDING', ?10, ?10)",
                rusqlite::params![task_id, room_id, d.start, d.end, d.category, d.work_title, d.season, d.episode, d.reason, now],
            )?;
        }
        tx.commit()
    })
    .map_err(|e| format!("保存观看区间失败: {}", e))?;
    Ok((detected.len(), warnings))
}

/// 解码录播关键帧，返回 (文件内秒数, 与上一关键帧相比在动的画面面积占比)
fn keyframe_activity(path: &str) -> Result<Vec<(f64, f64)>, String> {
    let mut command = Command::new(crate::config::resolve_ffmpeg_path());
    apply_no_window(&mut command);
    let output = command
        .args([
            "-hide_banner", "-nostats", "-nostdin", "-loglevel", "info", "-skip_frame", "nokey", "-i", path, "-map", "0:v:0",
            "-vf", "scale=64:36,format=gray,showinfo", "-fps_mode", "passthrough", "-an", "-f", "rawvideo", "pipe:1",
        ])
        .output()
        .map_err(|e| format!("启动 FFmpeg 失败: {}", e))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("解析录播画面失败: {}", stderr.lines().rev().take(3).collect::<Vec<_>>().join(" ")));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let times: Vec<f64> = stderr
        .lines()
        .filter_map(|line| line.split("pts_time:").nth(1))
        .filter_map(|rest| rest.split_whitespace().next()?.parse::<f64>().ok())
        .collect();
    Ok(frame_activity(&output.stdout, &times, 64 * 36))
}

fn frame_activity(raw: &[u8], times: &[f64], frame_size: usize) -> Vec<(f64, f64)> {
    let frames: Vec<&[u8]> = raw.chunks_exact(frame_size).collect();
    let n = frames.len().min(times.len());
    (1..n)
        .map(|i| {
            let moved = frames[i].iter().zip(frames[i - 1]).filter(|(a, b)| (**a as i16 - **b as i16).abs() > PIXEL_DIFF).count();
            (times[i], moved as f64 / frame_size as f64)
        })
        .collect()
}

/// 以 SMOOTH_SECS 为窗口求平均，消除单帧切镜头的抖动
fn smooth_activity(samples: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let half = SMOOTH_SECS / 2.0;
    let (mut lo, mut hi, mut sum) = (0usize, 0usize, 0.0);
    samples
        .iter()
        .map(|&(t, _)| {
            while hi < samples.len() && samples[hi].0 <= t + half {
                sum += samples[hi].1;
                hi += 1;
            }
            while samples[lo].0 < t - half {
                sum -= samples[lo].1;
                lo += 1;
            }
            (t, sum / (hi - lo).max(1) as f64)
        })
        .collect()
}

/// 观看阈值：整场活跃度 10 分位当作"聊天"基线，阈值比基线高 BASELINE_MARGIN，限制在 [MIN_ACTIVE, MAX_ACTIVE]
fn activity_threshold(smooth: &[(f64, f64)]) -> f64 {
    if smooth.is_empty() {
        return MIN_ACTIVE;
    }
    let mut values: Vec<f64> = smooth.iter().map(|s| s.1).collect();
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let baseline = values[values.len() / 10];
    (baseline + BASELINE_MARGIN).clamp(MIN_ACTIVE, MAX_ACTIVE)
}

/// 活跃度持续高于阈值的时段；间隔不超过 GAP_MERGE_SECS 的合并（中途暂停聊天），短于 MIN_BLOCK_SECS 的丢弃
fn watch_blocks(smooth: &[(f64, f64)], threshold: f64) -> Vec<(f64, f64)> {
    let mut runs: Vec<(f64, f64)> = Vec::new();
    let mut open: Option<f64> = None;
    let mut last_t = 0.0;
    for &(t, v) in smooth {
        match (open, v >= threshold) {
            (None, true) => open = Some(t),
            (Some(start), false) => {
                runs.push((start, last_t));
                open = None;
            }
            _ => {}
        }
        last_t = t;
    }
    if let Some(start) = open {
        runs.push((start, last_t));
    }
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for run in runs {
        match merged.last_mut() {
            Some(prev) if run.0 - prev.1 <= GAP_MERGE_SECS => prev.1 = run.1,
            _ => merged.push(run),
        }
    }
    merged.into_iter().filter(|(a, b)| b - a >= MIN_BLOCK_SECS).collect()
}

/// 一分钟的信号摘要，作为大模型的一行输入
#[derive(Clone, Debug)]
struct MinuteLine {
    start: f64,
    end: f64,
    text: String,
}

fn minute_lines(smooth: &[(f64, f64)], pass: &FullPass, events: &[DanmakuEvent], from: f64, to: f64) -> Vec<MinuteLine> {
    let mut lines = Vec::new();
    let mut t = (from / 60.0).floor() * 60.0;
    while t < to {
        let end = t + 60.0;
        let act: Vec<f64> = smooth.iter().filter(|s| s.0 >= t && s.0 < end).map(|s| s.1).collect();
        let act = if act.is_empty() { 0.0 } else { act.iter().sum::<f64>() / act.len() as f64 };
        let segs: Vec<&AsrSegment> = pass.segments.iter().filter(|s| s.start >= t && s.start < end).collect();
        let (mut streamer, mut other, mut music) = (0.0, 0.0, 0.0);
        let mut langs: HashMap<&str, f64> = HashMap::new();
        let (mut streamer_text, mut other_text) = (String::new(), String::new());
        for s in &segs {
            let dur = s.end - s.start;
            let text = s.zh_text.as_deref().unwrap_or(&s.text).trim();
            if s.event == "BGM" {
                music += dur;
            }
            if s.is_streamer() {
                streamer += dur;
                push_clip(&mut streamer_text, text, 40);
            } else if !s.text.trim().is_empty() {
                // 带背景音乐的片中人声（UP 主配乐解说、歌词）也算片中人声，否则配乐解说视频几乎看不到台词
                // 秒数只计纯人声，避免与音乐重复计算；配乐句子的文字加 ♪ 前缀以便区分
                if s.event != "BGM" {
                    other += dur;
                    *langs.entry(s.lang.as_str()).or_default() += dur;
                    push_clip(&mut other_text, &s.text, 40);
                } else {
                    push_clip(&mut other_text, &format!("♪{}", s.text.trim()), 40);
                }
            }
        }
        let lang = langs.into_iter().max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)).map(|(l, _)| l).unwrap_or("");
        let dm = danmaku_hints(events, t, end);
        let mut text = format!("{} 画面{:.2} 主播{:.0}s 片中人声{:.0}s{} 音乐{:.0}s", hms(t), act, streamer, other, if lang.is_empty() { String::new() } else { format!("({})", lang) }, music);
        if !streamer_text.is_empty() {
            text.push_str(&format!(" | 主播：{}", streamer_text));
        }
        if !other_text.is_empty() {
            text.push_str(&format!(" | 片中：{}", other_text));
        }
        if !dm.is_empty() {
            text.push_str(&format!(" | 弹幕：{}", dm));
        }
        lines.push(MinuteLine { start: t, end, text });
        t = end;
    }
    lines
}

fn push_clip(buf: &mut String, text: &str, max_chars: usize) {
    let used = buf.chars().count();
    if text.is_empty() || used >= max_chars {
        return;
    }
    if !buf.is_empty() {
        buf.push(' ');
    }
    buf.extend(text.chars().take(max_chars - used));
}

/// 弹幕里提示作品与分集的词，以及这一分钟刷屏最多的两句
fn danmaku_hints(events: &[DanmakuEvent], from: f64, to: f64) -> String {
    const KEYS: [&str; 10] = ["集", "话", "OP", "op", "ED", "ed", "片头", "片尾", "下一", "第"];
    let mut hits: Vec<String> = Vec::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for e in events.iter().filter(|e| e.kind == DanmakuKind::Chat && e.t >= from && e.t < to) {
        let text = e.text.trim();
        let len = text.chars().count();
        if len < 2 || len > 16 {
            continue;
        }
        *counts.entry(text).or_default() += 1;
        if KEYS.iter().any(|k| text.contains(k)) && hits.len() < 3 && !hits.iter().any(|h| h == text) {
            hits.push(text.to_string());
        }
    }
    let mut top: Vec<(&str, usize)> = counts.into_iter().filter(|(_, c)| *c >= 3).collect();
    top.sort_by(|a, b| b.1.cmp(&a.1));
    for (text, _) in top.into_iter().take(2) {
        if !hits.iter().any(|h| h == text) {
            hits.push(text.to_string());
        }
    }
    hits.join("、")
}

const LABEL_RULES: &str = "你在分析一场 B 站直播的录播。主播有时会在直播里和观众一起观看视频内容（reaction），例如番剧、动画、电影、电视剧、综艺、晚会/颁奖典礼、纪录片、解说视频。\n\
下面按分钟列出信号：画面活跃度（0~1，主播看视频时内容铺满画面一般在 0.5 以上，聊天时较低）、主播说话秒数、片中人声秒数与语种、音乐秒数、主播与片中台词摘录（♪ 开头的是带背景音乐的片中声音，可能是配乐解说，也可能是歌词）、弹幕关键词。\n\
任务：找出主播在观看视频内容的区间，并按作品与集数切分。\n\
规则：\n\
- 只标注观看视频内容。主播自己玩游戏、聊天、唱歌、读弹幕、看直播间外的网页或图片都不算。\n\
- 直播间标题只是参考，常常写的是预告或别的内容（例如标题写某部番，实际看的是别的视频）；作品名、集数必须以录播里的实际内容（台词、画面、主播说的话）为准，和标题冲突时以内容为准。\n\
- 看 B 站 UP 主的系列视频时，每个视频算一\"集\"：上一个视频以\"今天的视频就到这里\"\"评论区见\"等结尾，下一个视频以一句设问式开场白或片头开始，随后才是\"大家好，我是XX\"。\n\
- 同一部作品连续看了多集时按集拆开；分集点参考片头曲/片尾曲（连续的音乐）、画面活跃度短暂下降（切集、选集）、弹幕里的\"第N集/下一集/OP/ED\"、主播说\"下一集\"等。\n\
- 电影、晚会、单个视频整部算一个区间。\n\
- 中途暂停聊天之后继续看同一集，仍算这一集，不要拆开，也不要把暂停部分剔除。\n\
- 区间用行号 startLine/endLine 表示（含首尾），区间按时间顺序、互不重叠。\n\
- workTitle：作品名，不加书名号；能和\"观看记录\"里的作品对上的，写法保持一致；实在看不出写\"未知作品\"。\n\
- season：季或部，如\"第二季\"，没有就留空；episode：集数，如\"第3集\"，电影或无法确定时留空。\n\
- 季与集数依据\"观看记录\"推断，主播通常接着上次的进度往下看：\n\
  · 有\"Reaction 进度\"时，沿用同一作品最近的季，集数从上次看到的下一集往后编；标\"未评阅\"的是未经人工确认的识别结果，和投稿记录冲突时以投稿为准；\n\
  · 投稿标题末尾的（a~b）表示那次投稿包含第 a 到 b 集；\n\
  · 观看记录里的投稿如果已经包含本场日期的素材，季以该投稿标题为准；\n\
  · 否则用该季投稿里本场之前的素材总时长估算已看集数（番剧每集约 22~24 分钟），从下一集往后编；\n\
  · 不要因为标题里有\"继续\"之类的字样就推断成新的一季；依据不足时 episode 留空，不要从第1集硬编。\n\
- category：anime（番剧/动画）、movie（电影）、tv（电视剧）、show（综艺/晚会/节目）、video（其他视频）。\n\
- 没有观看视频内容时 items 返回空数组。";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LabelItem {
    start_line: usize,
    end_line: usize,
    #[serde(default)]
    category: String,
    #[serde(default)]
    work_title: String,
    #[serde(default)]
    season: String,
    #[serde(default)]
    episode: String,
    #[serde(default)]
    reason: String,
}

async fn label_chunk(settings: &settings::LlmSettings, mode: &str, room_title: &str, works: &[String], lines: &[MinuteLine]) -> Result<Vec<Detected>, String> {
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    let numbered = lines.iter().enumerate().map(|(i, l)| format!("[{}] {}", i, l.text)).collect::<Vec<_>>().join("\n");
    let works_text = if works.is_empty() { "（无）".to_string() } else { format!("\n{}", works.join("\n")) };
    let user = format!("直播间标题：{}\n截至本场的观看记录：{}\n\n逐分钟信号（[行号] 时间 …）：\n{}", room_title, works_text, numbered);
    let line = json!({"type": "integer", "minimum": 0, "maximum": lines.len() - 1});
    let schema = json!({
        "type": "object",
        "properties": {
            "items": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "startLine": line, "endLine": line,
                        "reason": {"type": "string"},
                        "category": {"type": "string", "enum": ["anime", "movie", "tv", "show", "video"]},
                        "workTitle": {"type": "string"},
                        "season": {"type": "string"},
                        "episode": {"type": "string"}
                    },
                    "required": ["startLine", "endLine", "reason", "category", "workTitle", "season", "episode"]
                }
            }
        },
        "required": ["items"]
    });
    let value = llm::chat_json(settings, mode, LABEL_RULES, &user, &schema).await?;
    let items: Vec<LabelItem> = serde_json::from_value(value["items"].clone()).map_err(|e| format!("模型输出字段不完整: {}", e))?;
    let mut out: Vec<Detected> = items
        .into_iter()
        .filter(|i| i.start_line <= i.end_line && i.end_line < lines.len())
        .map(|i| Detected {
            start: lines[i.start_line].start,
            end: lines[i.end_line].end,
            category: if i.category.is_empty() { "video".into() } else { i.category },
            work_title: clean_title(&i.work_title),
            season: i.season.trim().to_string(),
            episode: i.episode.trim().to_string(),
            reason: i.reason.trim().to_string(),
        })
        .collect();
    out.sort_by(|a, b| a.start.partial_cmp(&b.start).unwrap_or(std::cmp::Ordering::Equal));
    // 去掉与前一条重叠的部分
    for i in 1..out.len() {
        if out[i].start < out[i - 1].end {
            out[i].start = out[i - 1].end;
        }
    }
    Ok(out.into_iter().filter(|d| d.end - d.start >= 60.0).collect())
}

/// 逐句字幕分段：每个窗口的时长与相邻窗口的重叠
const SEG_WINDOW_SECS: f64 = 1800.0;
const SEG_OVERLAP_SECS: f64 = 300.0;
/// 单次给模型的字幕行数上限，控制输入长度
const SEG_MAX_ROWS: usize = 500;
/// 两个窗口给出的分界相距不超过这么多秒视为同一处
const SEG_DEDUP_SECS: f64 = 60.0;
/// 分段短于这么多秒时并入前一段
const SEG_MIN_SECS: f64 = 90.0;
/// 段与段之间有聊天空档时，空档结束到下一段开头不超过这么多秒，就把上一段截止在空档开始处
const SEG_GAP_LEAD_SECS: f64 = 180.0;

const SEGMENT_RULES: &str = "你在分析一场直播录播里主播连续观看的一长段视频内容，需要把它切成一段段独立的内容。\n\
下面是这段时间内按时间顺序的逐句字幕，每行带行号与时间：\n\
- \"主播\"是主播本人说的话；\"片中\"是视频里的声音；\"片中（有配乐）\"是带背景音乐的片中声音（解说配乐或歌词）。外语原声可能被识别成谐音乱码。\n\
任务：找出每一段新内容开始的那一行。\"一段\"指一个独立的视频或一集节目，例如一个 UP 主视频、一期节目、一集剧集。\n\
判断依据（自己综合判断，不要只认某个固定说法）：\n\
- 上一段通常有收尾：总结、\"视频就到这里\"\"下期再见\"\"点赞关注/三连\"、广告口播、片尾曲等；\n\
- 新一段通常有开场：设问式开场白、片头、自我介绍（\"大家好，我是…\"）、新的主题/案件/人物/地点突然出现；分界取在新一段的第一句（包括开场设问、片头），不要取在自我介绍那句；\n\
- 同一个视频里的章节切换、插播广告、主播暂停下来聊天，都不算新的一段；\n\
- 很多视频开头先放一段精彩片段或预告，过几分钟才出现\"大家好\"\"欢迎收看\"。所以单凭自我介绍/欢迎语不能断定是新一段：它前面要有上一段的收尾，或者前后内容的主题、系列明显不同；前面没有收尾、主题又同类（比如同一系列、同一话题）时，它只是同一个视频的正式开场，不要在这里分段；\n\
- 窗口开头如果正处在某段内容中间，不要把第一行当成新段的开始，除非那里确实是新内容的开场。\n\
对每个新段返回：startLine（行号）、title（这段内容的主题，简短概括，如\"美国警察偷袭违禁品案\"）、reason（依据）。没有新段开始时返回空数组。";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SegStart {
    start_line: usize,
    #[serde(default)]
    title: String,
    #[serde(default)]
    reason: String,
}

/// 把连续的非番剧/剧集区间合成一段，用逐句字幕让大模型找出其中每个独立视频的开头，重新切分。
/// 返回新的区间列表，以及每个区间的起点是否已由字幕确定（确定的不再做黑屏/台词精修）。
async fn segment_by_transcript(
    settings: &settings::LlmSettings,
    mode: &str,
    pass: &FullPass,
    works: &[String],
    items: Vec<Detected>,
    notes: &mut Vec<String>,
) -> (Vec<Detected>, Vec<bool>) {
    let episodic = |d: &Detected| matches!(d.category.as_str(), "anime" | "tv" | "movie");
    let mut out: Vec<Detected> = Vec::new();
    let mut fixed: Vec<bool> = Vec::new();
    let mut i = 0;
    while i < items.len() {
        if episodic(&items[i]) {
            out.push(items[i].clone());
            fixed.push(false);
            i += 1;
            continue;
        }
        // 连续的非番剧区间（中间聊天空档不超过 GAP_MERGE_SECS）合成一组
        let mut j = i + 1;
        while j < items.len() && !episodic(&items[j]) && items[j].start - items[j - 1].end <= GAP_MERGE_SECS {
            j += 1;
        }
        let group = &items[i..j];
        match transcript_starts(settings, mode, pass, works, group[0].start, group[group.len() - 1].end).await {
            Ok(starts) if starts.iter().any(|(t, _, _)| *t > group[0].start + SEG_MIN_SECS && *t < group[group.len() - 1].end - SEG_MIN_SECS) => {
                notes.push(format!(
                    "字幕分段 {}~{}：{}",
                    hms(group[0].start),
                    hms(group[group.len() - 1].end),
                    starts.iter().map(|(t, title, _)| format!("{} {}", hms(*t), title)).collect::<Vec<_>>().join(" | ")
                ));
                let segs = build_segments(group, &starts);
                // 组首段的起点仍是分钟级的，和前面番剧相邻时还要走精修
                fixed.push(false);
                fixed.extend(std::iter::repeat(true).take(segs.len() - 1));
                out.extend(segs);
            }
            Ok(_) => {
                notes.push(format!("字幕分段 {}~{}：组内没有找到分界，保留原结果", hms(group[0].start), hms(group[group.len() - 1].end)));
                out.extend(group.iter().cloned());
                fixed.extend(std::iter::repeat(false).take(group.len()));
            }
            Err(err) => {
                notes.push(format!("字幕分段 {}~{} 失败：{}", hms(group[0].start), hms(group[group.len() - 1].end), err));
                out.extend(group.iter().cloned());
                fixed.extend(std::iter::repeat(false).take(group.len()));
            }
        }
        i = j;
    }
    (out, fixed)
}

/// 分窗口读完 [from, to] 的逐句字幕，返回各段开头 (秒, 标题, 依据)，按时间排序并去重
async fn transcript_starts(settings: &settings::LlmSettings, mode: &str, pass: &FullPass, works: &[String], from: f64, to: f64) -> Result<Vec<(f64, String, String)>, String> {
    let mut starts: Vec<(f64, String, String)> = Vec::new();
    let mut win = from;
    while win < to {
        let win_end = (win + SEG_WINDOW_SECS).min(to);
        let mut rows: Vec<(f64, String)> = pass
            .segments
            .iter()
            .filter(|s| s.start >= win && s.start < win_end)
            .filter_map(|seg| {
                let (who, text, cap) = if seg.is_streamer() {
                    ("主播", seg.zh_text.as_deref().unwrap_or(&seg.text), 30)
                } else if seg.event == "BGM" {
                    ("片中（有配乐）", seg.text.as_str(), 80)
                } else {
                    ("片中", seg.text.as_str(), 80)
                };
                let text: String = text.trim().chars().take(cap).collect();
                (!text.is_empty()).then(|| (seg.start, format!("{}：{}", who, text)))
            })
            .collect();
        // 每次最多给模型 SEG_MAX_ROWS 行，超出时这个窗口提前结束，下一个窗口从这里往回重叠
        let mut win_end = win_end;
        if rows.len() > SEG_MAX_ROWS {
            win_end = rows[SEG_MAX_ROWS].0;
            rows.truncate(SEG_MAX_ROWS);
        }
        if rows.len() >= 5 {
            let numbered = rows.iter().enumerate().map(|(i, (t, text))| format!("[{}] {} {}", i, hms(*t), text)).collect::<Vec<_>>().join("\n");
            let works_text = if works.is_empty() { "（无）".to_string() } else { format!("\n{}", works.join("\n")) };
            let user = format!("截至本场的观看记录（供参考命名）：{}\n\n字幕（{}~{}）：\n{}", works_text, hms(win), hms(win_end), numbered);
            let schema = json!({
                "type": "object",
                "properties": {
                    "starts": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "startLine": {"type": "integer", "minimum": 0, "maximum": rows.len() - 1},
                                "title": {"type": "string"},
                                "reason": {"type": "string"}
                            },
                            "required": ["startLine", "title", "reason"]
                        }
                    }
                },
                "required": ["starts"]
            });
            let value = llm::chat_json(settings, mode, SEGMENT_RULES, &user, &schema).await?;
            let found: Vec<SegStart> = serde_json::from_value(value["starts"].clone()).map_err(|e| format!("模型输出字段不完整: {}", e))?;
            for f in found.into_iter().filter(|f| f.start_line < rows.len()) {
                // 第一句提前半秒，避免切掉开头
                let t = (rows[f.start_line].0 - 0.5).max(from);
                let title = f.title.trim().chars().take(40).collect::<String>();
                match starts.iter_mut().find(|(x, _, _)| (x - t).abs() <= SEG_DEDUP_SECS) {
                    // 重叠区里两个窗口都给出时，取离窗口边缘更远那次（上下文更完整），这里简单保留先给出的
                    Some(_) => {}
                    None => starts.push((t, title, f.reason.trim().chars().take(60).collect())),
                }
            }
        }
        if win_end >= to {
            break;
        }
        // 至少前进窗口长度的一半，避免行数很密时原地打转
        win = (win_end - SEG_OVERLAP_SECS).max(win + (win_end - win) / 2.0).max(win + 1.0);
    }
    starts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    Ok(starts)
}

/// 按字幕给出的各段开头切分一组区间：段落覆盖整组时间范围（同一视频中途暂停聊天也保留在段内），
/// 但下一段开头前紧挨着的聊天空档不算进上一段；过短的段并入前一段。
fn build_segments(group: &[Detected], starts: &[(f64, String, String)]) -> Vec<Detected> {
    let (from, to) = (group[0].start, group[group.len() - 1].end);
    let template = &group[0];
    // 段开头：整组起点 + 字幕给出的开头（落在组内且离起点足够远的）
    let mut heads: Vec<(f64, String, String)> = vec![(from, String::new(), template.reason.clone())];
    for (t, title, why) in starts {
        if *t > from + SEG_MIN_SECS && *t < to - SEG_MIN_SECS {
            heads.push((*t, title.clone(), why.clone()));
        } else if (*t - from).abs() <= SEG_MIN_SECS && heads.len() == 1 {
            // 组起点附近给出的开头只用来补标题
            heads[0].1 = title.clone();
        }
    }
    // 组内各区间之间的聊天空档
    let gaps: Vec<(f64, f64)> = group.windows(2).filter(|w| w[1].start - w[0].end > 60.0).map(|w| (w[0].end, w[1].start)).collect();
    let mut out: Vec<Detected> = Vec::new();
    for (k, (start, title, why)) in heads.iter().enumerate() {
        let next = heads.get(k + 1).map(|h| h.0).unwrap_or(to);
        let mut end = next;
        // 只有后面还有一段时才截掉它前面的聊天空档；最后一段要覆盖到组尾
        if k + 1 < heads.len() {
            if let Some(gap) = gaps.iter().filter(|(a, b)| *a > *start && *b <= next && next - *b <= SEG_GAP_LEAD_SECS).last() {
                end = gap.0;
            }
        }
        // 来自原区间的作品名作底，字幕给出的主题写进理由，方便人工核对
        let base = group.iter().filter(|d| d.start < end && d.end > *start).max_by(|a, b| {
            let ov = |d: &Detected| d.end.min(end) - d.start.max(*start);
            ov(a).partial_cmp(&ov(b)).unwrap_or(std::cmp::Ordering::Equal)
        }).unwrap_or(template);
        let mut seg = base.clone();
        seg.start = *start;
        seg.end = end;
        seg.episode = String::new();
        seg.reason = if title.is_empty() { why.clone() } else { format!("{}｜{}", title, why) };
        match out.last_mut() {
            // 过短的段并入前一段；前一段已在聊天空档处截止时不再延长，免得把空档吞进去
            // 前一段在聊天空档处截止时，短段单独保留，不丢内容
            Some(prev) if end - start < SEG_MIN_SECS && (prev.end - start).abs() < 1.0 => prev.end = prev.end.max(end),
            _ => out.push(seg),
        }
    }
    // 原区间带集数（如系列视频接着上次编号）时，按段顺延编号
    // 只取最后一串数字（"第2季第5集"取 5），并沿用原来的写法（第N集/第N期等）
    let ep = template.episode.as_str();
    let last_digits = ep.rfind(|c: char| c.is_ascii_digit()).map(|end| {
        let begin = ep[..=end].rfind(|c: char| !c.is_ascii_digit()).map(|i| i + ep[i..].chars().next().unwrap().len_utf8()).unwrap_or(0);
        (begin, end + 1)
    });
    match last_digits.and_then(|(b, e)| ep[b..e].parse::<u32>().ok().map(|n| (b, e, n))) {
        Some((b, e, n)) => {
            // 同名作品的段按出现顺序连续编号，保留原来的补零位数（EP05 → EP06）
            let width = e - b;
            let mut k = 0;
            for seg in out.iter_mut() {
                if seg.work_title == template.work_title {
                    seg.episode = format!("{}{:0width$}{}", &ep[..b], n + k, &ep[e..], width = width);
                    k += 1;
                } else if let Some(d) = group.iter().find(|d| d.start <= seg.start && d.end > seg.start) {
                    seg.episode = d.episode.clone();
                }
            }
        }
        None => {
            // 原来没有集数时保留各段所在原区间的集数
            for seg in out.iter_mut() {
                if let Some(d) = group.iter().find(|d| d.start <= seg.start && d.end > seg.start) {
                    seg.episode = d.episode.clone();
                }
            }
        }
    }
    out
}

/// 黑屏检测：分钟级分界前后各看这么多秒
const BLACK_WINDOW: f64 = 150.0;
const BLACK_FPS: f64 = 4.0;
/// 连续这么多秒画面中部几乎全黑才算黑屏
const BLACK_MIN_SECS: f64 = 1.0;

/// 找出 [from, to] 内的黑屏段（会话时间）。只看画面中部，避开直播间叠加的时钟、头像、弹幕。
fn black_runs(segs: &[LiveRecordSegment], from: f64, to: f64) -> Vec<(f64, f64)> {
    const W: usize = 32;
    const H: usize = 18;
    let mut runs = Vec::new();
    for seg in segs {
        let (a, b) = (from.max(seg.offset_start as f64), to.min(seg.offset_end as f64));
        if b - a < BLACK_MIN_SECS {
            continue;
        }
        let local = a - seg.offset_start as f64;
        let mut command = Command::new(crate::config::resolve_ffmpeg_path());
        apply_no_window(&mut command);
        let filter = format!("fps={},crop=iw*0.7:ih*0.7:iw*0.25:ih*0.15,scale={}:{},format=gray", BLACK_FPS, W, H);
        let Ok(output) = command
            .args(["-hide_banner", "-nostats", "-nostdin", "-loglevel", "error", "-threads", "2", "-ss", &format!("{:.3}", local), "-t", &format!("{:.3}", b - a), "-i", &seg.file_path, "-map", "0:v:0", "-vf", &filter, "-an", "-f", "rawvideo", "pipe:1"])
            .output()
        else {
            continue;
        };
        let mut start: Option<usize> = None;
        let frames: Vec<&[u8]> = output.stdout.chunks_exact(W * H).collect();
        for (i, frame) in frames.iter().map(Some).chain(std::iter::once(None)).enumerate() {
            let dark = frame.is_some_and(|f| {
                let mean = f.iter().map(|&v| v as f64).sum::<f64>() / f.len() as f64;
                let bright = f.iter().filter(|&&v| v >= 35).count();
                mean < 20.0 && bright * 10 <= f.len() // 平均很暗，且亮像素不超过一成
            });
            match (dark, start) {
                (true, None) => start = Some(i),
                (false, Some(s)) => {
                    if (i - s) as f64 / BLACK_FPS >= BLACK_MIN_SECS {
                        runs.push((a + s as f64 / BLACK_FPS, a + i as f64 / BLACK_FPS));
                    }
                    start = None;
                }
                _ => {}
            }
        }
    }
    runs
}

// 分钟级分界的偏差实测可达 4 分钟，前后都多看一些
const REFINE_BEFORE: f64 = 300.0;
const REFINE_AFTER: f64 = 300.0;
const REFINE_RULES: &str = "你在帮忙确定一场直播录播里，主播连续观看的两段内容（两集番剧/剧集，或两个 UP 主视频）之间的精确分界。\n\
下面按时间顺序给出分界附近十分钟内的逐句台词和画面信号，每行带行号与时间：\n\
- \"主播\"是主播本人说的话；\"片中\"是视频里的声音，\"片中（有配乐）\"是带背景音乐的片中声音（解说配乐或歌词）；外语原声会被识别成谐音乱码，片头曲/片尾曲的歌词也会成段出现（短句、重复、押韵）。\n\
- UP 主视频：上一个视频常以\"今天的视频就到这里\"\"欢迎在评论区留言\"\"点赞投币\"、广告口播等结束；下一个视频常以一句设问式开场白或片头开始，随后是\"大家好，我是XX\"。分界取在下一个视频的第一句（包括开场设问），不要取在\"大家好\"那句。\n\
- \"画面静止\"/\"黑屏\"表示从这一刻起画面几乎不动或纯黑，可能是切集，也可能只是正片里的静止镜头或暗场。\n\
任务：找出下一段开始的那一行。上一集通常以片尾曲（成段歌词）和可能的下集预告结束；下一集从片尾曲之后的第一句正片台词、片头或画面静止（黑屏）之后开始。\n\
主播说\"下一集\"\"片尾\"\"片头\"\"opening/ending\"等也是线索，但主播的话常比画面晚几秒。\n\
返回 startLine（下一集开始的行号）和 reason（简短依据）；如果实在无法判断，startLine 返回 -1。";

/// 用分界附近的逐句台词和画面静止点，让大模型把两集的分界定到具体一句。返回 (分界秒数, 依据)。
#[allow(clippy::too_many_arguments)]
async fn refine_boundary(settings: &settings::LlmSettings, mode: &str, pass: &FullPass, samples: &[(f64, f64)], blacks: &[(f64, f64)], guess: f64, prev_label: &str, next_label: &str) -> Result<Option<(f64, String)>, String> {
    let (from, to) = (guess - REFINE_BEFORE, guess + REFINE_AFTER);
    let mut rows: Vec<(f64, String)> = Vec::new();
    for seg in pass.segments.iter().filter(|s| s.start >= from && s.start < to) {
        // 带背景音乐的句子（解说配乐、片尾曲歌词）也要保留，标出来即可
        let who = if seg.is_streamer() { "主播" } else if seg.event == "BGM" { "片中（有配乐）" } else { "片中" };
        let text = if seg.is_streamer() { seg.zh_text.as_deref().unwrap_or(&seg.text) } else { seg.text.as_str() };
        let text: String = text.trim().chars().take(40).collect();
        if !text.is_empty() {
            rows.push((seg.start, format!("{}：{}", who, text)));
        }
    }
    if blacks.is_empty() {
        // 只标出画面静止段的起点，避免静止镜头多时冲淡台词
        let mut prev_still = false;
        for (t, a) in samples.iter().filter(|(t, _)| *t >= from && *t < to) {
            let still = *a < 0.3;
            if still && !prev_still {
                rows.push((*t, "画面静止".to_string()));
            }
            prev_still = still;
        }
    } else {
        for (a, b) in blacks {
            rows.push((*a, format!("黑屏{:.1}秒（候选分界）", b - a)));
        }
    }
    if rows.len() < 3 {
        return Ok(None);
    }
    rows.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let numbered = rows.iter().enumerate().map(|(i, (t, text))| format!("[{}] {} {}", i, hms(*t), text)).collect::<Vec<_>>().join("\n");
    let must = if blacks.is_empty() { "" } else { "\n本段有多处黑屏，分界一定在其中一处\"黑屏（候选分界）\"上，startLine 必须是黑屏那一行；结合前后台词判断哪一处是上一集结束（片尾曲、下集预告之后）。" };
    let user = format!("上一段：{}\n下一段：{}\n初步判断的分界在 {} 附近（可能偏差 1~4 分钟）。{}\n\n{}", prev_label, next_label, hms(guess), must, numbered);
    let schema = json!({
        "type": "object",
        "properties": {
            "startLine": {"type": "integer", "minimum": -1, "maximum": rows.len() - 1},
            "reason": {"type": "string"}
        },
        "required": ["startLine", "reason"]
    });
    let value = llm::chat_json(settings, mode, REFINE_RULES, &user, &schema).await?;
    let line = value.get("startLine").and_then(|v| v.as_i64()).unwrap_or(-1);
    let reason = value.get("reason").and_then(|v| v.as_str()).unwrap_or("").trim().chars().take(80).collect::<String>();
    if line < 0 || line as usize >= rows.len() {
        return Ok(None);
    }
    // 台词行提前半秒，避免切掉第一句的开头
    let (t, text) = &rows[line as usize];
    if !blacks.is_empty() && !text.starts_with("黑屏") {
        return Ok(None);
    }
    let at = if text.starts_with("画面静止") || text.starts_with("黑屏") { *t } else { (t - 0.5).max(from) };
    Ok(Some((at, reason)))
}

fn clean_title(title: &str) -> String {
    let t = title.trim().trim_matches(|c| c == '《' || c == '》').trim();
    if t.is_empty() {
        "未知作品".into()
    } else {
        t.to_string()
    }
}

/// 分批请求时，同一集可能被批次边界切成两段：首尾相接、作品与集数相同的合并
fn merge_same_episode(items: Vec<Detected>) -> Vec<Detected> {
    let mut out: Vec<Detected> = Vec::new();
    for item in items {
        match out.last_mut() {
            Some(prev) if prev.category == item.category && prev.work_title == item.work_title && item.work_title != "未知作品"
                && prev.season == item.season && prev.episode == item.episode && item.start - prev.end <= 60.0
                // 番剧、电视剧的两个空集号不能证明是同一集。
                && (!matches!(item.category.as_str(), "anime" | "tv") || !item.episode.trim().is_empty()) => {
                prev.end = prev.end.max(item.end);
            }
            _ => out.push(item),
        }
    }
    out
}

/// 片中人声连续出现的最短句数与句间最大间隔，用来认定"视频已经在播"
const SPEECH_RUN_LINES: usize = 5;
const SPEECH_RUN_GAP: f64 = 8.0;
/// 段尾片中人声停止后，主播聊天超过这么多秒才从段里剔除
const CHAT_TAIL_SECS: f64 = 60.0;

/// [lo, hi] 内第一段连续片中人声（至少 SPEECH_RUN_LINES 句、句间不超过 SPEECH_RUN_GAP 秒）的开头
fn speech_run_start(speech: &[(f64, f64)], lo: f64, hi: f64) -> Option<f64> {
    (0..speech.len()).filter(|&i| speech[i].0 >= lo && speech[i].0 <= hi).find_map(|i| {
        let mut n = 1;
        while i + n < speech.len() && n < SPEECH_RUN_LINES && speech[i + n].0 - speech[i + n - 1].1 <= SPEECH_RUN_GAP {
            n += 1;
        }
        (n >= SPEECH_RUN_LINES).then_some(speech[i].0)
    })
}

/// 边界吸附：区间起点吸附到附近画面活跃度上穿阈值处，终点吸附到下穿处；
/// 相邻两集的分界保持不动（已由 refine_boundary 精修）。结果限制在 [from, to] 内。
fn finalize_items(mut items: Vec<Detected>, smooth: &[(f64, f64)], threshold: f64, speech: &[(f64, f64)], from: f64, to: f64) -> Vec<Detected> {
    let window = |a: f64, b: f64| smooth.iter().filter(move |s| s.0 >= a && s.0 <= b);
    for i in 0..items.len() {
        let joined_prev = i > 0 && items[i].start - items[i - 1].end <= 60.0;
        if joined_prev {
            // 相邻两集的分界已由精修确定；正片里暗场很多，按画面最静处吸附反而容易偏，这里只消除缝隙
            let center = (items[i].start + items[i - 1].end) / 2.0;
            items[i - 1].end = center;
            items[i].start = center;
            // 非番剧/剧集：上一段片中人声结束后主播又聊了一阵（超过 CHAT_TAIL_SECS 没有片中人声），这段聊天不算进上一段
            if !matches!(items[i - 1].category.as_str(), "anime" | "tv" | "movie") {
                // 片中人声稀少的视频（纯配乐、外语识别不全）裁完会太短，这时不裁，免得整段被丢掉
                if let Some(last) = speech.iter().filter(|x| x.0 >= items[i - 1].start && x.1 <= center).map(|x| x.1).reduce(f64::max) {
                    if center - last > CHAT_TAIL_SECS && last - items[i - 1].start >= (center - items[i - 1].start) * 0.5 {
                        items[i - 1].end = last + 0.5;
                    }
                }
            }
        } else {
            let s = items[i].start;
            let mut prev = f64::MIN;
            for p in window(s - SNAP_SECS, s + SNAP_SECS) {
                if prev < threshold && p.1 >= threshold {
                    items[i].start = p.0;
                    break;
                }
                prev = p.1;
            }
            // 视频开着小窗或画面变化小时，画面变化量会晚于真正开播；片中人声已经连续出现的，以人声开头为准
            if let Some(t) = speech_run_start(speech, s - 60.0, items[i].start) {
                items[i].start = items[i].start.min(t - 0.5);
            }
        }
        let joined_next = i + 1 < items.len() && items[i + 1].start - items[i].end <= 60.0;
        if !joined_next {
            let e = items[i].end;
            let mut last_cross = None;
            let mut prev = f64::MAX;
            for p in window(e - SNAP_SECS, e + SNAP_SECS) {
                if prev >= threshold && p.1 < threshold {
                    last_cross = Some(p.0);
                }
                prev = p.1;
            }
            if let Some(t) = last_cross {
                items[i].end = t;
            }
        }
        items[i].start = items[i].start.max(from);
        items[i].end = items[i].end.min(to);
    }
    items.into_iter().filter(|d| d.end - d.start >= 60.0).collect()
}

/// 直播间标题里《》中的作品名，没有时用整个标题
fn work_from_room_title(title: &str) -> String {
    if let (Some(a), Some(b)) = (title.find('《'), title.find('》')) {
        if b > a {
            let inner = title[a + '《'.len_utf8()..b].trim();
            if !inner.is_empty() {
                return inner.to_string();
            }
        }
    }
    if title.trim().is_empty() {
        "未知作品".into()
    } else {
        title.trim().to_string()
    }
}

/// 该主播以往观影投稿里的作品名（标题中的《…》），帮助模型保持写法一致
/// 本场之前的观看记录，给大模型推断季与集数：
/// 1. Reaction 进度：该主播之前场次评阅过的区间（作品 / 季 / 集）；
/// 2. 观影投稿：用到该主播录播的投稿，标题（含季）与素材按直播日期的时长。
fn watch_history(db: &Db, room_id: &str, session_day: &str, session_start: DateTime<Utc>, task_id: i64) -> Vec<String> {
    let mut out = Vec::new();
    // 每场取最新一次识别的结果；只取本场之前的场次
    let progress: Vec<(String, String, String, String, String)> = db
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT IFNULL(lr.start_time, ''), ri.status, ri.work_title, ri.season, ri.episode FROM reaction_item ri \
                 JOIN reaction_task rt ON rt.id = ri.task_id \
                 LEFT JOIN live_record_task lr ON lr.id = json_extract(rt.record_ids, '$[0]') \
                 WHERE ri.room_id = ?1 AND ri.task_id != ?2 AND ri.status != 'DROP' AND ri.work_title != '' \
                   AND ri.task_id = (SELECT MAX(id) FROM reaction_task x WHERE x.record_ids = rt.record_ids AND x.status = 'COMPLETED') \
                 ORDER BY lr.start_time, ri.start_offset",
            )?;
            let rows = stmt.query_map(rusqlite::params![room_id, task_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?;
            rows.collect()
        })
        .unwrap_or_default();
    let mut lines: Vec<(String, Vec<String>)> = Vec::new();
    for (start, status, work, season, episode) in progress {
        // 按开播时间比较：同一天先播的场次也算"之前"
        let Ok(started) = DateTime::parse_from_rfc3339(&start) else { continue };
        if started.with_timezone(&Utc) >= session_start {
            continue;
        }
        let day = started.with_timezone(&chrono::Local).format("%Y%m%d").to_string();
        // 未评阅（待投稿）的是模型原始判断，可能有错，标出来让模型优先信已投稿的
        let mark = if status == "SUBMITTED" { "（已投稿）" } else { "（未评阅）" };
        let label = format!("{}{}", format!("《{}》{} {}", work, season, episode).trim(), mark);
        match lines.last_mut() {
            Some((d, list)) if *d == day => list.push(label),
            _ => lines.push((day, vec![label])),
        }
    }
    for (day, list) in lines.iter().rev().take(5).rev() {
        out.push(format!("- Reaction 进度 {}：{}", fmt_day(day), list.join("、")));
    }

    // 观影投稿：按直播日期汇总素材时长（路径里的 /YYYYMMDD/ 目录）
    let rows: Vec<(String, String, String, String)> = db
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT t.title, REPLACE(s.source_file_path, '\\', '/'), IFNULL(s.start_time, ''), IFNULL(s.end_time, '') FROM submission_task t \
                 JOIN task_source_video s ON s.task_id = t.task_id \
                 WHERE t.title LIKE '%《%' AND REPLACE(s.source_file_path, '\\', '/') LIKE ?1 ORDER BY t.created_at DESC, s.sort_order",
            )?;
            let rows = stmt.query_map([format!("%/{}/%", room_id)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            rows.collect()
        })
        .unwrap_or_default();
    let mut subs: Vec<(String, Vec<(String, f64)>)> = Vec::new();
    for (title, path, a, b) in rows {
        let day = source_day(&path, room_id);
        let mins = (clock_secs(&b) - clock_secs(&a)).max(0.0) / 60.0;
        let entry = match subs.iter_mut().position(|(t, _)| *t == title) {
            Some(i) => &mut subs[i].1,
            None => {
                subs.push((title.clone(), Vec::new()));
                &mut subs.last_mut().unwrap().1
            }
        };
        match entry.iter_mut().find(|(d, _)| *d == day) {
            Some(e) => e.1 += mins,
            None => entry.push((day, mins)),
        }
    }
    // 只看本场之前（含当天）的素材；重新识别旧场次时，之后日期的素材不参与推断
    for (_, days) in subs.iter_mut() {
        days.retain(|(d, _)| d.is_empty() || d.as_str() <= session_day);
    }
    subs.retain(|(_, days)| days.iter().any(|(d, _)| !d.is_empty()));
    subs.sort_by(|a, b| {
        let last = |v: &Vec<(String, f64)>| v.iter().map(|(d, _)| d.clone()).max().unwrap_or_default();
        last(&b.1).cmp(&last(&a.1))
    });
    for (title, mut days) in subs.into_iter().take(8) {
        days.sort_by(|a, b| a.0.cmp(&b.0));
        let parts: Vec<String> = days
            .iter()
            .map(|(d, m)| {
                let tag = if d.as_str() == session_day { "（本场当天）" } else { "" };
                format!("{} 约{:.0}分钟{}", if d.is_empty() { "日期未知".to_string() } else { fmt_day(d) }, m, tag)
            })
            .collect();
        out.push(format!("- 投稿「{}」素材：{}", title, parts.join("、")));
    }
    out
}

/// 素材所属的直播日期：房间目录后面的 YYYYMMDD 目录，或文件名里的 -YYYYMMDD-
fn source_day(path: &str, room_id: &str) -> String {
    let is_day = |p: &str| p.len() == 8 && p.starts_with("20") && p.bytes().all(|c| c.is_ascii_digit());
    let parts: Vec<&str> = path.split('/').collect();
    if let Some(i) = parts.iter().position(|p| *p == room_id) {
        if let Some(d) = parts.get(i + 1).filter(|p| is_day(p)) {
            return d.to_string();
        }
    }
    let name = parts.last().copied().unwrap_or("");
    name.split(['-', '_', ' ']).find(|p| is_day(p) && *p != room_id).unwrap_or("").to_string()
}

fn fmt_day(day: &str) -> String {
    if day.len() == 8 {
        format!("{}-{}-{}", &day[..4], &day[4..6], &day[6..])
    } else {
        day.to_string()
    }
}

/// "HH:MM:SS[.mmm]" 转秒
fn clock_secs(text: &str) -> f64 {
    text.split(':').fold(0.0, |acc, p| acc * 60.0 + p.trim().parse::<f64>().unwrap_or(0.0))
}

fn hms(secs: f64) -> String {
    let s = secs.max(0.0).round() as i64;
    format!("{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
}

/// 自动触发：开启了 Reaction 模式的主播，直播结束后为每场创建分析任务。
/// sessions 由自动切片的场次扫描传入：(房间, 录播ID, 是否都已就绪, 最后结束时间)
pub(super) fn auto_trigger(ctx: &ClipContext, sessions: &[(String, Vec<i64>, bool, DateTime<Utc>)], gap: chrono::Duration) -> Result<(), String> {
    let now = Utc::now();
    // 已有任务（自动建的按 session_key，手动建的按同一批录播）的场次不再自动创建，避免覆盖用户的评阅结果
    let existing: std::collections::HashSet<String> = ctx
        .db
        .with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT IFNULL(session_key, ''), room_id || '|' || record_ids FROM reaction_task")?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?.into_iter().flat_map(|(a, b)| [a, b]).collect())
        })
        .unwrap_or_default();
    for (room, ids, ready, last_end) in sessions {
        let key = format!("{}:{}", room, ids[0]);
        let ids_key = format!("{}|{}", room, serde_json::to_string(ids).unwrap_or_default());
        if !*ready || now - *last_end <= gap || existing.contains(&key) || existing.contains(&ids_key) {
            continue;
        }
        let Some(since) = room_auto_reaction_since(&ctx.db, room) else { continue };
        // 只处理开启之后结束的场次，避免开启瞬间回溯分析历史录播
        if since.map(|s| *last_end < s).unwrap_or(false) {
            continue;
        }
        let id = create_task(&ctx.db, room, ids, "AUTO", Some(&key))?;
        append_log(&ctx.app_log_path, &format!("reaction_task_created task_id={} session={} records={}", id, key, ids.len()));
    }
    Ok(())
}

/// 主播开启了 Reaction 模式时返回开启时间（可能为空），未开启返回 None
fn room_auto_reaction_since(db: &Db, room_id: &str) -> Option<Option<DateTime<Utc>>> {
    use rusqlite::OptionalExtension;
    let row: Option<(Option<i64>, Option<String>)> = db
        .with_conn(|conn| {
            conn.query_row("SELECT auto_reaction, auto_reaction_since FROM live_room_settings WHERE room_id = ?1", [room_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
        })
        .ok()
        .flatten();
    match row {
        Some((Some(flag), since)) if flag != 0 => Some(since.as_deref().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc))),
        _ => None,
    }
}

/// 场次时间轴区间 → 各录播文件内的起止（区间跨分段时拆成多段），供投稿的源视频使用
#[derive(Debug, Serialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FilePiece {
    pub source_file_path: String,
    pub start_time: String,
    pub end_time: String,
}

pub fn file_pieces(segs: &[LiveRecordSegment], start: f64, end: f64) -> Vec<FilePiece> {
    segs.iter()
        .filter_map(|s| {
            let a = start.max(s.offset_start as f64);
            let b = end.min(s.offset_end as f64);
            (b - a >= 1.0).then(|| FilePiece {
                source_file_path: s.file_path.clone(),
                start_time: clock(a - s.offset_start as f64),
                end_time: clock(b - s.offset_start as f64),
            })
        })
        .collect()
}

fn clock(secs: f64) -> String {
    let ms = (secs.max(0.0) * 1000.0).round() as i64;
    let (h, m, s, frac) = (ms / 3_600_000, ms % 3_600_000 / 60_000, ms % 60_000 / 1000, ms % 1000);
    if frac == 0 {
        format!("{:02}:{:02}:{:02}", h, m, s)
    } else {
        format!("{:02}:{:02}:{:02}.{:03}", h, m, s, frac)
    }
}

/// 读取场次录播分段（时间轴与分析一致），供命令层换算文件内时间
pub fn session_segments(db: &Db, room_id: &str, record_ids: &[i64], log: Option<&Path>) -> Result<Vec<LiveRecordSegment>, String> {
    Ok(normalize_segments_for_analysis(load_record_segments(db, room_id, record_ids)?, log))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(values: &[(f64, f64)]) -> Vec<(f64, f64)> {
        values.to_vec()
    }

    #[test]
    fn blocks_merge_short_pauses_and_drop_short_runs() {
        // 每 4 秒一个样本：0~1200 秒在看，1200~1500 暂停（5 分钟），1500~2400 继续看，3000~3100 短暂切屏
        let mut s = Vec::new();
        let mut t = 0.0;
        while t < 3600.0 {
            let v = if (t < 1200.0) || (1500.0..2400.0).contains(&t) || (3000.0..3100.0).contains(&t) { 0.7 } else { 0.25 };
            s.push((t, v));
            t += 4.0;
        }
        let blocks = watch_blocks(&series(&s), 0.45);
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].0 < 5.0 && (blocks[0].1 - 2396.0).abs() < 5.0);
    }

    #[test]
    fn pieces_split_across_record_files() {
        let t0 = Utc::now();
        let seg = |id, path: &str, a, b| LiveRecordSegment { record_id: id, file_path: path.into(), start_time: t0, end_time: t0, offset_start: a, offset_end: b };
        let segs = vec![seg(1, "a.mp4", 0, 3600), seg(2, "b.mp4", 3700, 7200)];
        let pieces = file_pieces(&segs, 3000.5, 4000.0);
        assert_eq!(
            pieces,
            vec![
                FilePiece { source_file_path: "a.mp4".into(), start_time: "00:50:00.500".into(), end_time: "01:00:00".into() },
                FilePiece { source_file_path: "b.mp4".into(), start_time: "00:00:00".into(), end_time: "00:05:00".into() },
            ]
        );
    }

    #[test]
    fn adjacent_episode_boundary_is_kept() {
        let mut s = Vec::new();
        let mut t = 0.0;
        while t < 3000.0 {
            // 1450~1470 切集画面静止
            s.push((t, if (1450.0..1470.0).contains(&t) { 0.1 } else { 0.7 }));
            t += 4.0;
        }
        let d = |a, b, ep: &str| Detected { start: a, end: b, category: "anime".into(), work_title: "x".into(), season: String::new(), episode: ep.into(), reason: String::new() };
        assert_eq!(merge_same_episode(vec![d(0.0, 1440.0, ""), d(1440.0, 3000.0, "")]).len(), 2);
        assert_eq!(merge_same_episode(vec![d(0.0, 720.0, "1"), d(720.0, 1440.0, "1")]).len(), 1);
        let out = finalize_items(vec![d(0.0, 1440.0, "1"), d(1440.0, 3000.0, "2")], &s, 0.45, &[], 0.0, 3000.0);
        assert_eq!(out.len(), 2);
        // 精修后的分界不再被拉到附近最静处（正片暗场会把分界带偏）
        assert_eq!(out[0].end, 1440.0);
        assert_eq!(out[0].end, out[1].start);
    }

    #[test]
    fn transcript_segments_split_group_and_skip_chat_gap() {
        let d = |a: f64, b: f64, ep: &str| Detected { start: a, end: b, category: "video".into(), work_title: "x".into(), season: String::new(), episode: ep.into(), reason: String::new() };
        // 两个原区间之间 2000~2100 是主播聊天，2100 新视频开始；1200 处还有一个视频开头
        let group = vec![d(0.0, 2000.0, "第41集"), d(2100.0, 3600.0, "第42集")];
        let starts = vec![(1200.0, "b".to_string(), String::new()), (2100.0, "c".to_string(), String::new()), (3550.0, "太短".to_string(), String::new())];
        let out = build_segments(&group, &starts);
        assert_eq!(out.iter().map(|s| (s.start, s.end)).collect::<Vec<_>>(), vec![(0.0, 1200.0), (1200.0, 2000.0), (2100.0, 3600.0)]);
        assert_eq!(out.iter().map(|s| s.episode.as_str()).collect::<Vec<_>>(), vec!["第41集", "第42集", "第43集"]);

        // 最后一段覆盖到组尾，不截掉末尾的聊天空档之后的内容；集数只顺延最后一串数字并沿用原写法
        let group = vec![d(0.0, 2000.0, "第2季第5期"), d(2100.0, 2200.0, "")];
        let out = build_segments(&group, &[(1200.0, "b".to_string(), String::new())]);
        assert_eq!(out.iter().map(|s| (s.start, s.end)).collect::<Vec<_>>(), vec![(0.0, 1200.0), (1200.0, 2200.0)]);
        assert_eq!(out.iter().map(|s| s.episode.as_str()).collect::<Vec<_>>(), vec!["第2季第5期", "第2季第6期"]);
    }

    #[test]
    fn start_moves_to_sustained_speech() {
        // 两句零星人声不算；从 494 起连续人声才算开播
        let speech = vec![(482.0, 482.5), (483.0, 484.0), (494.0, 496.0), (496.0, 498.0), (498.0, 501.0), (501.0, 507.0), (507.0, 513.0)];
        assert_eq!(speech_run_start(&speech, 420.0, 571.0), Some(494.0));
        assert_eq!(speech_run_start(&speech[..4], 420.0, 571.0), None);
    }

    #[test]
    fn trailing_chat_trimmed_for_videos_only() {
        let d = |a: f64, b: f64, cat: &str| Detected { start: a, end: b, category: cat.into(), work_title: "x".into(), season: String::new(), episode: String::new(), reason: String::new() };
        // 片中人声到 600 为止，600~800 是主播聊天
        let speech: Vec<(f64, f64)> = (0..60).map(|k| (k as f64 * 10.0, k as f64 * 10.0 + 8.0)).collect();
        let out = finalize_items(vec![d(0.0, 800.0, "video"), d(800.0, 1600.0, "video")], &[], 0.45, &speech, 0.0, 1600.0);
        assert_eq!(out[0].end, 598.5);
        let out = finalize_items(vec![d(0.0, 800.0, "anime"), d(800.0, 1600.0, "anime")], &[], 0.45, &speech, 0.0, 1600.0);
        assert_eq!(out[0].end, 800.0);
    }

    #[test]
    fn source_day_skips_room_folder() {
        assert_eq!(source_day("/a/live/25034104/20261204/test.mp4", "25034104"), "20261204");
        assert_eq!(source_day("/data/录播/录制-25034104-20261204-190559-198-x.mp4", "25034104"), "20261204");
        assert_eq!(source_day("/data/x.mp4", "25034104"), "");
    }

    #[test]
    fn room_title_work_extraction() {
        assert_eq!(work_from_room_title("一起看《为美好世界献上祝福》第二季"), "为美好世界献上祝福");
        assert_eq!(work_from_room_title("看TGA"), "看TGA");
    }
}
