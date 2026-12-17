//! 从投稿文件/来源提取主播与直播归属信息，供投稿简介一键填充。

use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionAuthorMetaRequest {
    pub sources: Vec<SubmissionAuthorMetaSource>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionAuthorMetaSource {
    pub bvid: Option<String>,
    pub aid: Option<i64>,
    pub file_path: Option<String>,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionAuthorMeta {
    pub streamer_name: String,
    pub space_url: String,
    pub live_room_url: String,
    pub live_time: String,
    pub live_title: String,
}

impl SubmissionAuthorMeta {
    fn merge_missing_from(&mut self, other: SubmissionAuthorMeta) {
        if self.streamer_name.trim().is_empty() {
            self.streamer_name = other.streamer_name;
        }
        if self.space_url.trim().is_empty() {
            self.space_url = other.space_url;
        }
        if self.live_room_url.trim().is_empty() {
            self.live_room_url = other.live_room_url;
        }
        if self.live_time.trim().is_empty() {
            self.live_time = other.live_time;
        }
        if self.live_title.trim().is_empty() {
            self.live_title = other.live_title;
        }
    }
}

fn json_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(raw)) => raw.trim().to_string(),
        Some(Value::Number(raw)) => raw.to_string(),
        _ => String::new(),
    }
}

fn format_beijing_datetime(dt: DateTime<Utc>) -> String {
    let beijing = ChronoDuration::hours(8);
    (dt + beijing).format("%Y-%m-%d %H:%M:%S").to_string()
}

fn format_rfc3339_beijing(value: &str) -> String {
    let raw = value.trim();
    if raw.is_empty() {
        return String::new();
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return format_beijing_datetime(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S") {
        return naive.format("%Y-%m-%d %H:%M:%S").to_string();
    }
    raw.to_string()
}

const AUTHOR_META_HTTP_TIMEOUT_SECS: u64 = 8;

async fn get_json_with_timeout(
    client: &BilibiliClient,
    url: &str,
    params: &[(String, String)],
    auth: Option<&AuthInfo>,
    use_wbi: bool,
) -> Result<Value, String> {
    match timeout(
        Duration::from_secs(AUTHOR_META_HTTP_TIMEOUT_SECS),
        client.get_json(url, params, auth, use_wbi),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => Err("请求超时".to_string()),
    }
}

fn normalize_bilibili_ids(
    bvid: Option<&str>,
    aid: Option<i64>,
) -> (Option<String>, Option<i64>) {
    let raw = bvid.unwrap_or("").trim();
    let mut resolved_bvid = None;
    let mut resolved_aid = aid.filter(|value| *value > 0);
    if !raw.is_empty() {
        let lower = raw.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("av") {
            if let Ok(parsed) = rest.trim().parse::<i64>() {
                if parsed > 0 && resolved_aid.is_none() {
                    resolved_aid = Some(parsed);
                }
            }
        }
        if let Some(index) = raw.find("BV") {
            let candidate: String = raw[index..]
                .chars()
                .take_while(|ch| ch.is_ascii_alphanumeric())
                .collect();
            if candidate.len() >= 10 {
                resolved_bvid = Some(candidate);
            }
        }
    }
    (resolved_bvid, resolved_aid)
}

fn format_unix_beijing(value: i64) -> String {
    if value <= 0 {
        return String::new();
    }
    DateTime::<Utc>::from_timestamp(value, 0)
        .map(format_beijing_datetime)
        .unwrap_or_default()
}

fn live_room_url(room_id: &str) -> String {
    let trimmed = room_id.trim();
    if trimmed.is_empty() || trimmed == "0" {
        String::new()
    } else {
        format!("https://live.bilibili.com/{}", trimmed)
    }
}

fn space_url(uid: &str) -> String {
    let trimmed = uid.trim();
    if trimmed.is_empty() || trimmed == "0" {
        String::new()
    } else {
        format!("https://space.bilibili.com/{}", trimmed)
    }
}

fn parse_record_file_stem(stem: &str) -> Option<(String, String, String)> {
    // 录制-房间号-YYYYMMDD-HHMMSS[-毫秒]-标题
    let parts: Vec<&str> = stem.strip_prefix("录制-")?.split('-').collect();
    if parts.len() < 3 || parts[1].len() != 8 || parts[2].len() != 6 {
        return None;
    }
    let naive = chrono::NaiveDateTime::parse_from_str(
        &format!("{}{}", parts[1], parts[2]),
        "%Y%m%d%H%M%S",
    )
    .ok()?;
    let ms = parts
        .get(3)
        .filter(|part| (1..=3).contains(&part.len()) && part.chars().all(|ch| ch.is_ascii_digit()));
    let start = match ms {
        Some(ms) => {
            let beijing = chrono::FixedOffset::east_opt(8 * 3600)?;
            let millis = ms.parse().ok()?;
            naive
                .and_local_timezone(beijing)
                .single()?
                .with_timezone(&Utc)
                + ChronoDuration::milliseconds(millis)
        }
        None => naive.and_utc(),
    };
    let title = parts[if ms.is_some() { 4 } else { 3 }..].join("-");
    Some((parts[0].to_string(), format_beijing_datetime(start), title))
}

async fn fetch_live_uid_by_room(client: &BilibiliClient, room_id: &str) -> String {
    let params = vec![("room_id".to_string(), room_id.to_string())];
    let data = match get_json_with_timeout(
        client,
        "https://api.live.bilibili.com/room/v1/Room/get_info",
        &params,
        None,
        false,
    )
    .await
    {
        Ok(value) => value,
        Err(_) => return String::new(),
    };
    let uid = json_text(data.get("uid"));
    if uid == "0" {
        String::new()
    } else {
        uid
    }
}

async fn fetch_live_room_by_uid(
    client: &BilibiliClient,
    uid: &str,
) -> (String, String) {
    let params = vec![("uid".to_string(), uid.to_string())];
    let data = match get_json_with_timeout(
        client,
        "https://api.live.bilibili.com/live_user/v1/Master/info",
        &params,
        None,
        false,
    )
    .await
    {
        Ok(value) => value,
        Err(_) => return (String::new(), String::new()),
    };
    let room_id = json_text(data.get("room_id"));
    let uname = json_text(data.get("info").and_then(|info| info.get("uname")));
    (room_id, uname)
}

async fn resolve_local_author_meta(
    state: &State<'_, AppState>,
    file_path: &str,
) -> SubmissionAuthorMeta {
    let mut meta = SubmissionAuthorMeta::default();
    let trimmed = file_path.trim();
    if trimmed.is_empty() {
        return meta;
    }
    let path = Path::new(trimmed);

    // 1) 录制时写入的同名 metadata.json 侧车文件
    let sidecar_path = path.with_extension("metadata.json");
    if let Ok(content) = fs::read_to_string(&sidecar_path) {
        if let Ok(value) = serde_json::from_str::<Value>(&content) {
            let room_id = json_text(value.get("roomId"));
            let uid = json_text(value.get("uid"));
            meta.streamer_name = json_text(value.get("nickname"));
            meta.live_title = json_text(value.get("title"));
            meta.live_time = format_rfc3339_beijing(&json_text(value.get("startTime")));
            meta.live_room_url = live_room_url(&room_id);
            meta.space_url = space_url(&uid);
        }
    }

    // 2) 录播任务表（含手动导入的录播）
    if let Ok(Some((room_id, start_time, title))) = state.db.with_conn(|conn| {
        conn.query_row(
            "SELECT room_id, start_time, title FROM live_record_task WHERE file_path = ?1 ORDER BY id DESC LIMIT 1",
            [trimmed],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                ))
            },
        )
        .optional()
    }) {
        if meta.live_room_url.trim().is_empty() {
            meta.live_room_url = live_room_url(&room_id);
        }
        if meta.live_time.trim().is_empty() {
            meta.live_time = format_rfc3339_beijing(&start_time);
        }
        if meta.live_title.trim().is_empty() {
            meta.live_title = title.trim().to_string();
        }
        if meta.streamer_name.trim().is_empty() && !room_id.trim().is_empty() {
            if let Ok(Some(nickname)) = state.db.with_conn(|conn| {
                conn.query_row(
                    "SELECT nickname FROM anchor WHERE uid = ?1 LIMIT 1",
                    [room_id.as_str()],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()
            }) {
                meta.streamer_name = nickname.unwrap_or_default().trim().to_string();
            }
        }
        if meta.space_url.trim().is_empty() && !room_id.trim().is_empty() {
            let uid = fetch_live_uid_by_room(&state.bilibili, &room_id).await;
            meta.space_url = space_url(&uid);
            if meta.streamer_name.trim().is_empty() && !uid.trim().is_empty() {
                let (_, uname) = fetch_live_room_by_uid(&state.bilibili, &uid).await;
                meta.streamer_name = uname;
            }
        }
    }

    // 3) 文件名兜底：录制-房间号-日期-时间-标题
    if let Some(stem) = path.file_stem().and_then(|value| value.to_str()) {
        if let Some((room_id, start_time, title)) = parse_record_file_stem(stem) {
            if meta.live_room_url.trim().is_empty() {
                meta.live_room_url = live_room_url(&room_id);
            }
            if meta.live_time.trim().is_empty() {
                meta.live_time = start_time;
            }
            if meta.live_title.trim().is_empty() {
                meta.live_title = title.trim().to_string();
            }
        }
    }

    meta
}

async fn resolve_bilibili_video_author_meta(
    state: &State<'_, AppState>,
    auth: Option<&AuthInfo>,
    bvid: Option<&str>,
    aid: Option<i64>,
) -> SubmissionAuthorMeta {
    let mut meta = SubmissionAuthorMeta::default();
    let (resolved_bvid, resolved_aid) = normalize_bilibili_ids(bvid, aid);
    let mut params = Vec::new();
    if let Some(bvid) = resolved_bvid {
        params.push(("bvid".to_string(), bvid));
    } else if let Some(aid) = resolved_aid {
        params.push(("aid".to_string(), aid.to_string()));
    }
    if params.is_empty() {
        return meta;
    }
    let url = format!("{}/x/web-interface/view", state.bilibili.base_url());
    let data = match get_json_with_timeout(&state.bilibili, &url, &params, auth, false).await {
        Ok(value) => value,
        Err(_) => return meta,
    };
    let owner = data.get("owner");
    let owner_mid = owner
        .and_then(|value| value.get("mid"))
        .and_then(|value| value.as_i64())
        .filter(|value| *value > 0);
    let owner_name = json_text(owner.and_then(|value| value.get("name")));
    let title = json_text(data.get("title"));
    let pubdate = data
        .get("pubdate")
        .and_then(|value| value.as_i64())
        .or_else(|| data.get("ctime").and_then(|value| value.as_i64()))
        .unwrap_or(0);

    meta.streamer_name = owner_name;
    meta.space_url = owner_mid
        .map(|value| space_url(&value.to_string()))
        .unwrap_or_default();
    meta.live_time = format_unix_beijing(pubdate);
    meta.live_title = title;

    if let Some(owner_mid) = owner_mid {
        let (room_id, uname) =
            fetch_live_room_by_uid(&state.bilibili, &owner_mid.to_string()).await;
        meta.live_room_url = live_room_url(&room_id);
        if meta.streamer_name.trim().is_empty() {
            meta.streamer_name = uname;
        }
    }
    meta
}

#[tauri::command]
pub async fn submission_author_meta(
    state: State<'_, AppState>,
    request: SubmissionAuthorMetaRequest,
) -> Result<ApiResponse<SubmissionAuthorMeta>, String> {
    let auth = state
        .login_store
        .load_auth_info(&state.db)
        .ok()
        .flatten();
    let mut merged = SubmissionAuthorMeta::default();
    let mut seen = HashSet::new();
    for source in request.sources {
        let dedupe_key = format!(
            "{}|{}|{}",
            source.bvid.as_deref().unwrap_or("").trim(),
            source.aid.unwrap_or(0),
            source.file_path.as_deref().unwrap_or("").trim()
        );
        if !seen.insert(dedupe_key) {
            continue;
        }
        if let Some(file_path) = normalize_optional_text(source.file_path.clone()) {
            let local = resolve_local_author_meta(&state, &file_path).await;
            merged.merge_missing_from(local);
        }
        let bvid = normalize_optional_text(source.bvid.clone());
        let aid = source.aid.filter(|value| *value > 0);
        if bvid.is_some() || aid.is_some() {
            let remote = resolve_bilibili_video_author_meta(
                &state,
                auth.as_ref(),
                bvid.as_deref(),
                aid,
            )
            .await;
            merged.merge_missing_from(remote);
        }
        if !merged.streamer_name.trim().is_empty()
            && !merged.space_url.trim().is_empty()
            && !merged.live_room_url.trim().is_empty()
            && !merged.live_time.trim().is_empty()
            && !merged.live_title.trim().is_empty()
        {
            break;
        }
    }
    Ok(ApiResponse::success(merged))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_record_file_stem_extracts_room_time_title() {
        let parsed = parse_record_file_stem(
            "录制-25034104-20261028-124006-263-困了就睡，醒了就播-别过蓝狗生活！",
        )
        .expect("parse");
        assert_eq!(parsed.0, "25034104");
        assert_eq!(parsed.1, "2026-10-28 12:40:06");
        assert_eq!(parsed.2, "困了就睡，醒了就播-别过蓝狗生活！");

        let parsed = parse_record_file_stem("录制-25034104-20261024-110010-大唐创业史0.0")
            .expect("parse own format");
        assert_eq!(parsed.1, "2026-10-24 19:00:10");
    }

    #[test]
    fn normalize_bilibili_ids_handles_av_and_bv_inputs() {
        assert_eq!(
            normalize_bilibili_ids(Some("av12345"), None),
            (None, Some(12345))
        );
        assert_eq!(
            normalize_bilibili_ids(Some("https://www.bilibili.com/video/BV1xx411c7mD?p=1"), None),
            (Some("BV1xx411c7mD".to_string()), None)
        );
        assert_eq!(
            normalize_bilibili_ids(Some("av12345"), Some(999)),
            (None, Some(999))
        );
    }

    #[test]
    fn format_helpers_keep_blank_when_missing() {
        assert_eq!(space_url("0"), "");
        assert_eq!(live_room_url(""), "");
        assert_eq!(format_unix_beijing(0), "");
        assert_eq!(
            space_url("168598"),
            "https://space.bilibili.com/168598"
        );
        assert_eq!(
            live_room_url("1017"),
            "https://live.bilibili.com/1017"
        );
    }
}
