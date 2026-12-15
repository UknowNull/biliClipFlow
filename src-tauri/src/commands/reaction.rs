//! Reaction 模式的命令：触发分析、查询与编辑观看区间、投稿前换算源视频与读取投稿模板。
//! 投稿本身由前端调用 submission_create / submission_update 完成。

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::State;

use crate::api::ApiResponse;
use crate::commands::anchor::normalize_record_ids;
use crate::highlight::reaction::{self, FilePiece};
use crate::utils::now_rfc3339;
use crate::AppState;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionSession {
    pub task_id: i64,
    pub record_ids: Vec<i64>,
    pub status: String,
    pub stage: Option<String>,
    pub progress: f64,
    pub error_message: Option<String>,
    pub item_count: i64,
    pub submitted_count: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionItem {
    pub id: i64,
    pub task_id: i64,
    pub start_offset: f64,
    pub end_offset: f64,
    pub category: String,
    pub work_title: String,
    pub season: String,
    pub episode: String,
    pub reason: String,
    pub status: String,
    pub submission_task_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionItemInput {
    pub id: i64,
    pub start_offset: f64,
    pub end_offset: f64,
    pub category: Option<String>,
    pub work_title: String,
    pub season: Option<String>,
    pub episode: Option<String>,
    pub status: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionItemPieces {
    pub item_id: i64,
    pub pieces: Vec<FilePiece>,
}

const ITEM_COLUMNS: &str = "id, task_id, start_offset, end_offset, IFNULL(category, ''), IFNULL(work_title, ''), IFNULL(season, ''), IFNULL(episode, ''), IFNULL(reason, ''), status, submission_task_id";

fn map_item(row: &rusqlite::Row) -> rusqlite::Result<ReactionItem> {
    Ok(ReactionItem {
        id: row.get(0)?,
        task_id: row.get(1)?,
        start_offset: row.get(2)?,
        end_offset: row.get(3)?,
        category: row.get(4)?,
        work_title: row.get(5)?,
        season: row.get(6)?,
        episode: row.get(7)?,
        reason: row.get(8)?,
        status: row.get(9)?,
        submission_task_id: row.get(10)?,
    })
}

fn load_item(state: &AppState, id: i64) -> Result<ReactionItem, String> {
    state
        .db
        .with_conn(|conn| conn.query_row(&format!("SELECT {} FROM reaction_item WHERE id = ?1", ITEM_COLUMNS), [id], map_item))
        .map_err(|e| format!("读取观看区间失败: {}", e))
}

fn ok_or<T>(result: Result<T, String>) -> ApiResponse<T> {
    match result {
        Ok(value) => ApiResponse::success(value),
        Err(err) => ApiResponse::error(err),
    }
}

/// 手动触发一场直播的 Reaction 分析
#[tauri::command(async)]
pub fn reaction_analyze(state: State<'_, AppState>, room_id: String, record_ids: Vec<i64>) -> ApiResponse<i64> {
    let ids = normalize_record_ids(&record_ids);
    if room_id.trim().is_empty() || ids.is_empty() {
        return ApiResponse::error("参数无效");
    }
    ok_or(reaction::create_task(&state.db, room_id.trim(), &ids, "MANUAL", None))
}

/// 主播各场次最近一次 Reaction 分析的状态与区间数
#[tauri::command(async)]
pub fn reaction_sessions(state: State<'_, AppState>, room_id: String) -> ApiResponse<Vec<ReactionSession>> {
    let result = state.db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT t.id, t.record_ids, t.status, t.stage, t.progress, t.error_message, \
               (SELECT COUNT(*) FROM reaction_item i WHERE i.task_id = t.id AND i.status <> 'DROP'), \
               (SELECT COUNT(*) FROM reaction_item i WHERE i.task_id = t.id AND i.status = 'SUBMITTED') \
             FROM reaction_task t WHERE t.room_id = ?1 AND t.id IN \
               (SELECT MAX(id) FROM reaction_task WHERE room_id = ?1 GROUP BY record_ids) \
             ORDER BY t.id DESC",
        )?;
        let rows = stmt.query_map([room_id.trim()], |row| {
            Ok(ReactionSession {
                task_id: row.get(0)?,
                record_ids: serde_json::from_str(&row.get::<_, String>(1)?).unwrap_or_default(),
                status: row.get(2)?,
                stage: row.get(3)?,
                progress: row.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                error_message: row.get(5)?,
                item_count: row.get(6)?,
                submitted_count: row.get(7)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
    });
    ok_or(result.map_err(|e| format!("读取 Reaction 任务失败: {}", e)))
}

#[tauri::command(async)]
pub fn reaction_items(state: State<'_, AppState>, task_id: i64) -> ApiResponse<Vec<ReactionItem>> {
    let result = state.db.with_conn(|conn| {
        let mut stmt = conn.prepare(&format!("SELECT {} FROM reaction_item WHERE task_id = ?1 ORDER BY start_offset", ITEM_COLUMNS))?;
        let rows = stmt.query_map([task_id], map_item)?;
        rows.collect::<Result<Vec<_>, _>>()
    });
    ok_or(result.map_err(|e| format!("读取观看区间失败: {}", e)))
}

/// 保存评阅修改：起止、作品名、季、集、类别、状态（PENDING / DROP）
#[tauri::command(async)]
pub fn reaction_item_save(state: State<'_, AppState>, item: ReactionItemInput) -> ApiResponse<ReactionItem> {
    if !(item.end_offset - item.start_offset >= 1.0) || item.start_offset < 0.0 {
        return ApiResponse::error("起止时间无效");
    }
    let status = item.status.unwrap_or_else(|| "PENDING".into());
    if !matches!(status.as_str(), "PENDING" | "DROP" | "SUBMITTED") {
        return ApiResponse::error("状态无效");
    }
    // 已投稿的区间起止已经用于投稿，不允许再改
    match load_item(&state, item.id) {
        Ok(cur) if cur.status == "SUBMITTED" && ((cur.start_offset - item.start_offset).abs() > 0.01 || (cur.end_offset - item.end_offset).abs() > 0.01) => {
            return ApiResponse::error("已投稿的区间不能调整起止");
        }
        Err(err) => return ApiResponse::error(err),
        _ => {}
    }
    let now = now_rfc3339();
    let result = state.db.with_conn(|conn| {
        conn.execute(
            "UPDATE reaction_item SET start_offset = ?1, end_offset = ?2, category = COALESCE(?3, category), work_title = ?4, season = ?5, episode = ?6, status = ?7, update_time = ?8 WHERE id = ?9",
            rusqlite::params![
                item.start_offset,
                item.end_offset,
                item.category,
                item.work_title.trim(),
                item.season.unwrap_or_default().trim(),
                item.episode.unwrap_or_default().trim(),
                status,
                now,
                item.id
            ],
        )
    });
    if let Err(err) = result {
        return ApiResponse::error(format!("保存观看区间失败: {}", err));
    }
    ok_or(load_item(&state, item.id))
}

/// 手动新增一个观看区间（识别漏掉时用）
#[tauri::command(async)]
pub fn reaction_item_create(state: State<'_, AppState>, task_id: i64, start_offset: f64, end_offset: f64) -> ApiResponse<ReactionItem> {
    if !(end_offset - start_offset >= 1.0) || start_offset < 0.0 {
        return ApiResponse::error("起止时间无效");
    }
    let now = now_rfc3339();
    let result = state.db.with_conn(|conn| {
        let room_id: String = conn.query_row("SELECT room_id FROM reaction_task WHERE id = ?1", [task_id], |r| r.get(0))?;
        conn.execute(
            "INSERT INTO reaction_item (task_id, room_id, start_offset, end_offset, category, work_title, season, episode, reason, status, create_time, update_time) \
             VALUES (?1, ?2, ?3, ?4, 'video', '', '', '', '手动添加', 'PENDING', ?5, ?5)",
            rusqlite::params![task_id, room_id, start_offset, end_offset, now],
        )?;
        Ok(conn.last_insert_rowid())
    });
    match result {
        Ok(id) => ok_or(load_item(&state, id)),
        Err(err) => ApiResponse::error(format!("新增观看区间失败: {}", err)),
    }
}

/// 在 at 秒处把一个区间拆成两段，后一段沿用作品信息、集数留空待填
#[tauri::command(async)]
pub fn reaction_item_split(state: State<'_, AppState>, id: i64, at: f64) -> ApiResponse<Vec<ReactionItem>> {
    let item = match load_item(&state, id) {
        Ok(item) => item,
        Err(err) => return ApiResponse::error(err),
    };
    if at - item.start_offset < 1.0 || item.end_offset - at < 1.0 {
        return ApiResponse::error("拆分点必须在区间内部");
    }
    let now = now_rfc3339();
    let result = state.db.with_conn_mut(|conn| {
        let tx = conn.transaction()?;
        tx.execute("UPDATE reaction_item SET end_offset = ?1, update_time = ?2 WHERE id = ?3", rusqlite::params![at, now, id])?;
        tx.execute(
            "INSERT INTO reaction_item (task_id, room_id, start_offset, end_offset, category, work_title, season, episode, reason, status, create_time, update_time) \
             SELECT task_id, room_id, ?1, ?3, category, work_title, season, '', '手动拆分', 'PENDING', ?2, ?2 FROM reaction_item WHERE id = ?4",
            rusqlite::params![at, now, item.end_offset, id],
        )?;
        let new_id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(new_id)
    });
    match result {
        Ok(new_id) => match (load_item(&state, id), load_item(&state, new_id)) {
            (Ok(a), Ok(b)) => ApiResponse::success(vec![a, b]),
            (Err(e), _) | (_, Err(e)) => ApiResponse::error(e),
        },
        Err(err) => ApiResponse::error(format!("拆分失败: {}", err)),
    }
}

/// 把几个区间合并成一个（取最早起点、最晚终点，作品信息沿用最早的那个）
#[tauri::command(async)]
pub fn reaction_item_merge(state: State<'_, AppState>, ids: Vec<i64>) -> ApiResponse<ReactionItem> {
    let mut items = Vec::new();
    for id in &ids {
        match load_item(&state, *id) {
            Ok(item) => items.push(item),
            Err(err) => return ApiResponse::error(err),
        }
    }
    if items.len() < 2 || items.iter().any(|i| i.task_id != items[0].task_id) {
        return ApiResponse::error("请选择同一场次的至少两个区间");
    }
    items.sort_by(|a, b| a.start_offset.partial_cmp(&b.start_offset).unwrap_or(std::cmp::Ordering::Equal));
    let keep = items[0].id;
    let end = items.iter().map(|i| i.end_offset).fold(f64::MIN, f64::max);
    let now = now_rfc3339();
    let result = state.db.with_conn_mut(|conn| {
        let tx = conn.transaction()?;
        // 混入了未投稿的区间时，合并结果按待投稿处理
        let all_submitted = items.iter().all(|i| i.status == "SUBMITTED");
        tx.execute(
            "UPDATE reaction_item SET end_offset = ?1, update_time = ?2, \
               status = CASE WHEN ?4 THEN status ELSE 'PENDING' END, \
               submission_task_id = CASE WHEN ?4 THEN submission_task_id ELSE NULL END WHERE id = ?3",
            rusqlite::params![end, now, keep, all_submitted],
        )?;
        for item in items.iter().skip(1) {
            tx.execute("DELETE FROM reaction_item WHERE id = ?1", [item.id])?;
        }
        tx.commit()
    });
    if let Err(err) = result {
        return ApiResponse::error(format!("合并失败: {}", err));
    }
    ok_or(load_item(&state, keep))
}

#[tauri::command(async)]
pub fn reaction_item_delete(state: State<'_, AppState>, id: i64) -> ApiResponse<String> {
    match state.db.with_conn(|conn| conn.execute("DELETE FROM reaction_item WHERE id = ?1", [id])) {
        Ok(_) => ApiResponse::success("已删除".into()),
        Err(err) => ApiResponse::error(format!("删除失败: {}", err)),
    }
}

/// 把区间换算成各录播文件内的起止，作为投稿的源视频
#[tauri::command(async)]
pub fn reaction_item_pieces(state: State<'_, AppState>, task_id: i64, item_ids: Vec<i64>) -> ApiResponse<Vec<ReactionItemPieces>> {
    let task: Result<(String, String), _> = state
        .db
        .with_conn(|conn| conn.query_row("SELECT room_id, record_ids FROM reaction_task WHERE id = ?1", [task_id], |r| Ok((r.get(0)?, r.get(1)?))));
    let (room_id, ids_json) = match task {
        Ok(v) => v,
        Err(err) => return ApiResponse::error(format!("读取 Reaction 任务失败: {}", err)),
    };
    let record_ids: Vec<i64> = serde_json::from_str(&ids_json).unwrap_or_default();
    let segs = match reaction::session_segments(&state.db, &room_id, &record_ids, Some(state.app_log_path.as_path())) {
        // 缺文件时时间轴基准会变，换算出的文件内时间会错位，直接拒绝
        Ok(segs) if !segs.is_empty() && segs.len() == record_ids.len() => segs,
        Ok(segs) if !segs.is_empty() => return ApiResponse::error(format!("这场直播有 {} 个录播文件已不存在，时间无法对齐，不能投稿", record_ids.len() - segs.len())),
        Ok(_) => return ApiResponse::error("录播文件已不存在，无法投稿"),
        Err(err) => return ApiResponse::error(err),
    };
    let mut out = Vec::new();
    for id in item_ids {
        let item = match load_item(&state, id) {
            Ok(item) if item.task_id == task_id => item,
            Ok(_) => return ApiResponse::error("区间不属于该场次"),
            Err(err) => return ApiResponse::error(err),
        };
        let pieces = reaction::file_pieces(&segs, item.start_offset, item.end_offset);
        if pieces.is_empty() {
            return ApiResponse::error(format!("区间 {} 不在任何录播文件内", item.id));
        }
        out.push(ReactionItemPieces { item_id: id, pieces });
    }
    ApiResponse::success(out)
}

/// 评阅页直接播放用：整场录播的文件及其在场次时间轴上的起止，url 为本机视频服务地址。
/// flv（刚录完还没转成 mp4 或转换失败的分段）先转封装成 mp4 缓存再播放，不重新编码
#[tauri::command(async)]
pub fn reaction_record_files(app: tauri::AppHandle, state: State<'_, AppState>, room_id: String, record_ids: Vec<i64>) -> ApiResponse<Value> {
    use tauri::Manager;
    let ids = normalize_record_ids(&record_ids);
    if room_id.trim().is_empty() || ids.is_empty() {
        return ApiResponse::error("参数无效");
    }
    let segs = match reaction::session_segments(&state.db, room_id.trim(), &ids, Some(state.app_log_path.as_path())) {
        // 缺文件时时间轴基准会变，播放位置会和区间错位
        Ok(segs) if !segs.is_empty() && segs.len() == ids.len() => segs,
        Ok(segs) if !segs.is_empty() => return ApiResponse::error(format!("这场直播有 {} 个录播文件已不存在，无法播放整场录播", ids.len() - segs.len())),
        Ok(_) => return ApiResponse::error("录播文件已不存在"),
        Err(err) => return ApiResponse::error(err),
    };
    let cache = match app.path().app_cache_dir() {
        Ok(dir) => dir.join("reaction-play"),
        Err(err) => return ApiResponse::error(format!("无法定位缓存目录: {}", err)),
    };
    clean_play_cache(&cache);
    let mut out = Vec::new();
    for s in &segs {
        let src = std::path::PathBuf::from(&s.file_path);
        let playable = matches!(src.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("mp4" | "m4v" | "mov"));
        let play = if playable {
            src.clone()
        } else {
            match remux_for_play(&src, &cache, s.record_id) {
                Ok(p) => p,
                Err(err) => return ApiResponse::error(err),
            }
        };
        let url = match crate::media_server::url_for(&play) {
            Ok(u) => u,
            Err(err) => return ApiResponse::error(err),
        };
        out.push(json!({ "recordId": s.record_id, "path": s.file_path, "url": url, "offsetStart": s.offset_start, "offsetEnd": s.offset_end }));
    }
    ApiResponse::success(Value::Array(out))
}

/// 播放缓存保留天数：原 flv 一般很快会被录制流程转成 mp4，缓存只是过渡
const PLAY_CACHE_DAYS: u64 = 3;

fn clean_play_cache(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let ttl = std::time::Duration::from_secs(PLAY_CACHE_DAYS * 86400);
    for entry in entries.flatten() {
        let old = entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).map_or(false, |age| age > ttl);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// 同一缓存文件同时只允许一个转换在跑，其余调用等它完成后直接复用
static REMUXING: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());
static REMUX_DONE: std::sync::Condvar = std::sync::Condvar::new();

/// flv 转封装成 mp4（只换容器，几秒内完成）；源文件变化（大小、修改时间）后重新生成
fn remux_for_play(src: &std::path::Path, cache: &std::path::Path, record_id: i64) -> Result<std::path::PathBuf, String> {
    let meta = std::fs::metadata(src).map_err(|e| format!("读取录播文件失败: {}", e))?;
    let modified = meta.modified().ok();
    // 还在写入的分段转出来只是半截快照，直接让页面退回预览模式
    if modified.and_then(|t| t.elapsed().ok()).map_or(false, |age| age.as_secs() < 30) {
        return Err("有录播分段仍在写入，暂时无法播放整场录播".to_string());
    }
    let mtime = modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    std::fs::create_dir_all(cache).map_err(|e| format!("创建播放缓存目录失败: {}", e))?;
    let target = cache.join(format!("{}_{}_{}.mp4", record_id, meta.len(), mtime));

    let mut busy = REMUXING.lock().map_err(|_| "播放缓存状态异常".to_string())?;
    while busy.contains(&target) {
        busy = REMUX_DONE.wait(busy).map_err(|_| "播放缓存状态异常".to_string())?;
    }
    if target.exists() {
        return Ok(target);
    }
    busy.push(target.clone());
    drop(busy);
    let result = remux_file(src, &target);
    if let Ok(mut busy) = REMUXING.lock() {
        busy.retain(|p| p != &target);
    }
    REMUX_DONE.notify_all();
    result?;
    // 同一分段的旧缓存（源文件变化前生成的）不再需要
    if let Ok(entries) = std::fs::read_dir(cache) {
        let prefix = format!("{}_", record_id);
        for entry in entries.flatten() {
            let path = entry.path();
            if path != target && entry.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    Ok(target)
}

fn remux_file(src: &std::path::Path, target: &std::path::Path) -> Result<(), String> {
    let tmp = target.with_extension(format!("{}.part.mp4", uuid::Uuid::new_v4().simple()));
    let src_text = src.to_string_lossy().to_string();
    // HEVC 写成 hvc1 标签，系统播放器才认
    let hevc = crate::ffmpeg::run_ffprobe_capture(
        &["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name", "-of", "csv=p=0", &src_text].map(String::from),
    )
    .map(|(out, _)| out.trim() == "hevc")
    .unwrap_or(false);
    // 时间戳处理与录制端转封装一致，保证和录制端将来转出的 mp4 时间轴对齐
    let mut args: Vec<String> = [
        "-hide_banner", "-loglevel", "error", "-y", "-nostdin", "-fflags", "+genpts",
        "-i", &src_text, "-map", "0:v:0", "-map", "0:a:0?", "-c", "copy",
        "-avoid_negative_ts", "make_zero", "-movflags", "+faststart",
    ]
    .map(String::from)
    .to_vec();
    if hevc {
        args.extend(["-tag:v".to_string(), "hvc1".to_string()]);
    }
    args.push(tmp.to_string_lossy().to_string());
    if let Err(e) = crate::ffmpeg::run_ffmpeg(&args) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("flv 录播转换为可播放格式失败: {}", e));
    }
    std::fs::rename(&tmp, target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("保存播放缓存失败: {}", e)
    })
}

/// 投稿模板与可追加的投稿：取该主播录播投过的、标题带《》的观影投稿。
/// template 为最近一条的投稿信息与分段设置；targets 为已有 BV 的观影投稿，供追加分P
#[tauri::command(async)]
pub fn reaction_submit_context(state: State<'_, AppState>, room_id: String) -> ApiResponse<Value> {
    let pattern = format!("%/{}/%", room_id.trim());
    let result = state.db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT t.task_id, t.title, t.description, t.partition_id, t.tags, t.topic_id, t.mission_id, t.activity_title, t.video_type, \
               t.collection_id, t.collection_section_id, t.segment_prefix, t.baidu_sync_enabled, t.baidu_sync_path, t.baidu_sync_filename, \
               t.bilibili_uid, t.bvid, t.status, t.updated_at, t.cover_url \
             FROM submission_task t WHERE t.title LIKE '%《%' AND EXISTS ( \
               SELECT 1 FROM task_source_video s WHERE s.task_id = t.task_id AND REPLACE(s.source_file_path, '\\', '/') LIKE ?1) \
             ORDER BY t.created_at DESC LIMIT 60",
        )?;
        let rows = stmt.query_map([&pattern], |r| {
            Ok(json!({
                "taskId": r.get::<_, String>(0)?,
                "title": r.get::<_, String>(1)?,
                "description": r.get::<_, Option<String>>(2)?,
                "partitionId": r.get::<_, Option<i64>>(3)?,
                "tags": r.get::<_, Option<String>>(4)?,
                "topicId": r.get::<_, Option<i64>>(5)?,
                "missionId": r.get::<_, Option<i64>>(6)?,
                "activityTitle": r.get::<_, Option<String>>(7)?,
                "videoType": r.get::<_, Option<String>>(8)?,
                "collectionId": r.get::<_, Option<i64>>(9)?,
                "collectionSectionId": r.get::<_, Option<i64>>(10)?,
                "segmentPrefix": r.get::<_, Option<String>>(11)?,
                "baiduSyncEnabled": r.get::<_, Option<i64>>(12)?.unwrap_or(0) != 0,
                "baiduSyncPath": r.get::<_, Option<String>>(13)?,
                "baiduSyncFilename": r.get::<_, Option<String>>(14)?,
                "bilibiliUid": r.get::<_, Option<i64>>(15)?,
                "bvid": r.get::<_, Option<String>>(16)?,
                "status": r.get::<_, String>(17)?,
                "updatedAt": r.get::<_, Option<String>>(18)?,
                "coverUrl": r.get::<_, Option<String>>(19)?,
            }))
        })?;
        let mut list = rows.collect::<Result<Vec<_>, _>>()?;
        // 最近一条的分段设置
        if let Some(first) = list.first_mut() {
            let task_id = first["taskId"].as_str().unwrap_or_default().to_string();
            let config: Option<String> = conn
                .query_row(
                    "SELECT c.configuration_data FROM workflow_instances w JOIN workflow_configurations c ON c.config_id = w.configuration_id \
                     WHERE w.task_id = ?1 ORDER BY w.created_at DESC LIMIT 1",
                    [&task_id],
                    |r| r.get(0),
                )
                .optional()?;
            let config: Value = config.and_then(|c| serde_json::from_str(&c).ok()).unwrap_or(Value::Null);
            first["enableSegmentation"] = json!(config.get("enableSegmentation").and_then(|v| v.as_bool()).unwrap_or(true));
            first["segmentDurationSeconds"] = json!(config.pointer("/segmentationConfig/segmentDurationSeconds").and_then(|v| v.as_i64()).unwrap_or(133));
        }
        Ok(list)
    });
    match result {
        Ok(list) => {
            let template = list.first().cloned().unwrap_or(Value::Null);
            let targets: Vec<Value> = list.into_iter().filter(|t| t["bvid"].as_str().map(|b| !b.is_empty()).unwrap_or(false)).collect();
            ApiResponse::success(json!({ "template": template, "targets": targets }))
        }
        Err(err) => ApiResponse::error(format!("读取投稿模板失败: {}", err)),
    }
}

/// 投稿成功后标记区间已投稿，并记下投稿任务
#[tauri::command(async)]
pub fn reaction_mark_submitted(state: State<'_, AppState>, item_ids: Vec<i64>, submission_task_id: String) -> ApiResponse<String> {
    let now = now_rfc3339();
    let result = state.db.with_conn_mut(|conn| {
        let tx = conn.transaction()?;
        for id in &item_ids {
            tx.execute(
                "UPDATE reaction_item SET status = 'SUBMITTED', submission_task_id = ?1, update_time = ?2 WHERE id = ?3",
                rusqlite::params![submission_task_id, now, id],
            )?;
        }
        tx.commit()
    });
    match result {
        Ok(_) => ApiResponse::success("已标记".into()),
        Err(err) => ApiResponse::error(format!("标记已投稿失败: {}", err)),
    }
}

#[tauri::command(async)]
pub fn reaction_auto_get(state: State<'_, AppState>, room_id: String) -> ApiResponse<bool> {
    let result = state.db.with_conn(|conn| {
        conn.query_row("SELECT auto_reaction FROM live_room_settings WHERE room_id = ?1", [room_id.trim()], |r| r.get::<_, Option<i64>>(0))
            .optional()
    });
    match result {
        Ok(v) => ApiResponse::success(v.flatten().unwrap_or(0) != 0),
        Err(err) => ApiResponse::error(format!("读取 Reaction 模式设置失败: {}", err)),
    }
}

/// 开关主播的 Reaction 模式；首次开启时记录开启时间，只分析之后结束的场次
#[tauri::command(async)]
pub fn reaction_auto_set(state: State<'_, AppState>, room_id: String, enabled: bool) -> ApiResponse<bool> {
    let now = now_rfc3339();
    let room = room_id.trim().to_string();
    let result = state.db.with_conn(move |c| {
        if enabled {
            c.execute(
                "INSERT INTO live_room_settings (room_id, auto_reaction, auto_reaction_since, update_time) VALUES (?1, 1, ?2, ?2) \
                 ON CONFLICT(room_id) DO UPDATE SET auto_reaction = 1, \
                   auto_reaction_since = COALESCE(live_room_settings.auto_reaction_since, excluded.auto_reaction_since), update_time = excluded.update_time",
                (&room, &now),
            )
        } else {
            c.execute(
                "INSERT INTO live_room_settings (room_id, auto_reaction, update_time) VALUES (?1, 0, ?2) \
                 ON CONFLICT(room_id) DO UPDATE SET auto_reaction = 0, update_time = excluded.update_time",
                (&room, &now),
            )
        }
    });
    match result {
        Ok(_) => ApiResponse::success(enabled),
        Err(err) => ApiResponse::error(format!("保存 Reaction 模式设置失败: {}", err)),
    }
}
