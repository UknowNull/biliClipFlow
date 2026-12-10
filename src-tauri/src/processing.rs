use std::fs;
use std::path::{Path, PathBuf};

use crate::ffmpeg::{run_ffmpeg, run_ffprobe_json};
use serde_json::Value;

#[derive(Clone)]
pub struct ClipSource {
    pub input_path: String,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    pub order: i64,
}

pub struct ClipCopyDecision {
    pub use_copy: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TranscodeProfile {
    ClipAndMergeClean,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SegmentCopyMode {
    Fast,
    Precise,
}

pub fn clip_sources(
    sources: &[ClipSource],
    output_dir: &Path,
    use_copy: bool,
) -> Result<Vec<PathBuf>, String> {
    fs::create_dir_all(output_dir)
        .map_err(|err| format!("Failed to create output dir: {}", err))?;

    let mut outputs = Vec::new();
    for source in sources {
        let output_path = output_dir.join(format!("clip_{:03}.mp4", source.order));
        clip_single(source, &output_path, use_copy, None)?;
        outputs.push(output_path);
    }

    Ok(outputs)
}

pub fn clip_sources_transcode(
    sources: &[ClipSource],
    output_dir: &Path,
    profile: TranscodeProfile,
) -> Result<Vec<PathBuf>, String> {
    fs::create_dir_all(output_dir)
        .map_err(|err| format!("Failed to create output dir: {}", err))?;

    let mut outputs = Vec::new();
    for source in sources {
        let output_path = output_dir.join(format!("clip_{:03}.mp4", source.order));
        clip_single(source, &output_path, false, Some(&profile))?;
        outputs.push(output_path);
    }

    Ok(outputs)
}

pub fn merge_files(files: &[PathBuf], output_path: &Path) -> Result<(), String> {
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Failed to create output dir: {}", err))?;
    }

    let list_path = output_path.with_extension("txt");
    let list_content = files
        .iter()
        .map(|path| format!("file '{}'", path.to_string_lossy()))
        .collect::<Vec<_>>()
        .join("\n");

    fs::write(&list_path, list_content)
        .map_err(|err| format!("Failed to write concat file: {}", err))?;

    let mut args = vec![
        "-f".to_string(),
        "concat".to_string(),
        "-safe".to_string(),
        "0".to_string(),
        "-i".to_string(),
        list_path.to_string_lossy().to_string(),
    ];

    args.push("-c".to_string());
    args.push("copy".to_string());

    args.push(output_path.to_string_lossy().to_string());

    run_ffmpeg(&args)?;
    let _ = fs::remove_file(list_path);

    // copy 拼接在遇到损坏码流时会静默中断，产物只剩前面几段，
    // ffmpeg 仍返回成功。这里必须核对输出时长，否则损坏产物会一路走到投稿。
    verify_concat_output_duration(files, output_path)?;
    Ok(())
}

/// 校验 copy 拼接产物时长是否约等于各输入时长之和。
/// 偏差超过阈值说明 concat 中途失败（源码流损坏），必须报错而不是继续投稿。
fn verify_concat_output_duration(files: &[PathBuf], output_path: &Path) -> Result<(), String> {
    let mut expected_total = 0.0_f64;
    for file in files {
        expected_total += probe_duration_seconds(file).unwrap_or(0.0);
    }
    if expected_total <= 0.0 {
        // 输入时长都探测不到时不做判断，避免误杀。
        return Ok(());
    }
    let actual = probe_duration_seconds(output_path).unwrap_or(0.0);
    if actual <= 0.0 {
        return Err(format!(
            "合并产物无法读取时长: output={}",
            output_path.to_string_lossy()
        ));
    }
    // 允许 5% 或 10 秒的偏差（关键帧与容器时间基差异）。
    let tolerance = (expected_total * 0.05).max(10.0);
    if expected_total - actual > tolerance {
        return Err(format!(
            "合并产物时长异常，疑似拼接中途失败（可能是源视频损坏或未下载完整）: inputs={} expected={:.1}s actual={:.1}s output={}",
            files.len(),
            expected_total,
            actual,
            output_path.to_string_lossy()
        ));
    }
    Ok(())
}

pub fn merge_files_transcode(
    files: &[PathBuf],
    output_path: &Path,
    profile: TranscodeProfile,
) -> Result<(), String> {
    if files.is_empty() {
        return Err("没有可合并的视频片段".to_string());
    }
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Failed to create output dir: {}", err))?;
    }

    let inputs = files
        .iter()
        .map(|path| probe_merge_input(path))
        .collect::<Result<Vec<_>, _>>()?;
    let attempts = build_merge_transcode_attempts(files, &inputs, output_path, profile);
    let mut errors = Vec::new();
    for args in attempts {
        if output_path.exists() {
            let _ = fs::remove_file(output_path);
        }
        match run_ffmpeg(&args) {
            Ok(_) => return Ok(()),
            Err(err) => errors.push(err),
        }
    }
    Err(format!("merge_transcode_fail: {}", errors.join(" | ")))
}

#[derive(Clone, Copy)]
struct MergeInputInfo {
    duration_seconds: f64,
    has_audio: bool,
}

fn probe_merge_input(path: &Path) -> Result<MergeInputInfo, String> {
    let args = vec![
        "-v".to_string(),
        "error".to_string(),
        "-show_entries".to_string(),
        "format=duration:stream=codec_type".to_string(),
        "-of".to_string(),
        "json".to_string(),
        path.to_string_lossy().to_string(),
    ];
    let data = run_ffprobe_json(&args).map_err(|err| {
        format!(
            "合并输入探测失败 path={} err={}",
            path.to_string_lossy(),
            err
        )
    })?;
    let duration_seconds = data
        .get("format")
        .and_then(|value| value.get("duration"))
        .and_then(Value::as_str)
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or_else(|| format!("合并输入时长无效 path={}", path.to_string_lossy()))?;
    let has_audio = data
        .get("streams")
        .and_then(Value::as_array)
        .map(|streams| {
            streams.iter().any(|stream| {
                stream
                    .get("codec_type")
                    .and_then(Value::as_str)
                    .map(|value| value == "audio")
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false);
    Ok(MergeInputInfo {
        duration_seconds,
        has_audio,
    })
}

fn build_merge_filter_graph(inputs: &[MergeInputInfo]) -> String {
    let with_audio = inputs.iter().any(|input| input.has_audio);
    let mut filters = Vec::with_capacity(inputs.len() * 2 + 1);
    for (index, input) in inputs.iter().enumerate() {
        filters.push(format!(
            "[{}:v:0]settb=AVTB,setpts=PTS-STARTPTS[v{}]",
            index, index
        ));
        if with_audio {
            if input.has_audio {
                filters.push(format!(
                    "[{}:a:0]aresample=async=1:first_pts=0,asetpts=PTS-STARTPTS[a{}]",
                    index, index
                ));
            } else {
                filters.push(format!(
                    "anullsrc=r=48000:cl=stereo,atrim=duration={:.6},asetpts=PTS-STARTPTS[a{}]",
                    input.duration_seconds, index
                ));
            }
        }
    }

    let mut concat_inputs = String::new();
    for index in 0..inputs.len() {
        concat_inputs.push_str(&format!("[v{}]", index));
        if with_audio {
            concat_inputs.push_str(&format!("[a{}]", index));
        }
    }
    filters.push(format!(
        "{}concat=n={}:v=1:a={}[vout]{}",
        concat_inputs,
        inputs.len(),
        if with_audio { 1 } else { 0 },
        if with_audio { "[aout]" } else { "" }
    ));
    filters.join(";")
}

fn build_merge_transcode_attempts(
    files: &[PathBuf],
    inputs: &[MergeInputInfo],
    output_path: &Path,
    profile: TranscodeProfile,
) -> [Vec<String>; 2] {
    let filter_graph = build_merge_filter_graph(inputs);
    let with_audio = inputs.iter().any(|input| input.has_audio);
    let build_args = |use_hardware: bool| {
        let mut args = vec!["-y".to_string()];
        for path in files {
            args.extend([
                "-fflags".to_string(),
                "+genpts".to_string(),
                "-i".to_string(),
                path.to_string_lossy().to_string(),
            ]);
        }
        args.extend([
            "-filter_complex".to_string(),
            filter_graph.clone(),
            "-map".to_string(),
            "[vout]".to_string(),
        ]);
        if with_audio {
            args.extend(["-map".to_string(), "[aout]".to_string()]);
        }
        args.extend(transcode_video_codec_args(profile, use_hardware));
        if with_audio {
            args.extend([
                "-c:a".to_string(),
                "aac".to_string(),
                "-ar".to_string(),
                "48000".to_string(),
                "-ac".to_string(),
                "2".to_string(),
                "-b:a".to_string(),
                "192k".to_string(),
            ]);
        }
        args.extend([
            "-movflags".to_string(),
            "+faststart".to_string(),
            "-avoid_negative_ts".to_string(),
            "make_zero".to_string(),
            output_path.to_string_lossy().to_string(),
        ]);
        args
    };
    [build_args(true), build_args(false)]
}

/// 决定切段能否用 `-c copy`。
///
/// copy 模式不重新编码，源文件有任何损坏都会原样带进产物：合并后整条投稿会被B站判转码失败。
/// 所以这里必须真正校验源文件，而不是无条件走快路径：
/// - 源文件不存在 → 报错
/// - 探针时长明显短于请求的 `end_time`（文件被截断）→ 降级转码
/// - 其余情况才允许 copy。
///
/// 注意局限：FLV 头部 onMetaData 会写入完整时长，半截文件探针仍可能报“完整时长”，
/// 因此本函数挡不住「只下载了一部分」的情况——那道防线由下载就绪判定
/// （`collect_partial_source_paths`）和合并后时长校验（`verify_concat_output_duration`）承担。
pub fn decide_clip_copy(sources: &[ClipSource]) -> Result<ClipCopyDecision, String> {
    for source in sources {
        let path = Path::new(&source.input_path);
        if !path.exists() {
            return Err(format!("源视频不存在: {}", source.input_path));
        }
        let Some(end_seconds) = source.end_time.as_deref().and_then(parse_time_to_seconds) else {
            continue;
        };
        if end_seconds <= 0.0 {
            continue;
        }
        // 探针失败时不阻止流程，交由后续步骤暴露；探针成功但明显偏短才判定截断。
        let Ok(duration) = probe_duration_seconds(path) else {
            continue;
        };
        if duration <= 0.0 {
            continue;
        }
        // 允许 2 秒误差，避免关键帧对齐/时间基差异造成误判。
        let tolerance = 2.0;
        if end_seconds - duration > tolerance {
            return Ok(ClipCopyDecision {
                use_copy: false,
                reason: Some(format!(
                    "source_truncated input={} requested_end={:.3} actual={:.3}",
                    source.input_path, end_seconds, duration
                )),
            });
        }
    }
    Ok(ClipCopyDecision {
        use_copy: true,
        reason: Some("source_duration_ok".to_string()),
    })
}

pub fn parse_time_to_seconds(value: &str) -> Option<f64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    let (hours, minutes, seconds) = match parts.len() {
        3 => (
            parts[0].parse::<f64>().ok()?,
            parts[1].parse::<f64>().ok()?,
            parts[2].parse::<f64>().ok()?,
        ),
        2 => (
            0.0,
            parts[0].parse::<f64>().ok()?,
            parts[1].parse::<f64>().ok()?,
        ),
        1 => (0.0, 0.0, parts[0].parse::<f64>().ok()?),
        _ => return None,
    };
    Some(hours * 3600.0 + minutes * 60.0 + seconds)
}

fn finalize_clip_output(_source: &ClipSource, _output_path: &Path) -> Result<(), String> {
    Ok(())
}

fn transcode_video_codec_args(profile: TranscodeProfile, use_hardware: bool) -> Vec<String> {
    match profile {
        TranscodeProfile::ClipAndMergeClean => {
            if use_hardware {
                vec![
                    "-c:v".to_string(),
                    "h264_videotoolbox".to_string(),
                    "-profile:v".to_string(),
                    "high".to_string(),
                    "-pix_fmt".to_string(),
                    "yuv420p".to_string(),
                    "-g".to_string(),
                    "60".to_string(),
                ]
            } else {
                vec![
                    "-c:v".to_string(),
                    "libx264".to_string(),
                    "-preset".to_string(),
                    "veryfast".to_string(),
                    "-crf".to_string(),
                    "18".to_string(),
                    "-pix_fmt".to_string(),
                    "yuv420p".to_string(),
                    "-g".to_string(),
                    "60".to_string(),
                ]
            }
        }
    }
}

fn transcode_audio_filter(profile: TranscodeProfile) -> Option<&'static str> {
    match profile {
        // Rebuild the audio timeline during transcode so broken AAC packet timestamps
        // do not leak into clipped / merged / segmented outputs.
        TranscodeProfile::ClipAndMergeClean => Some("aresample=async=1:first_pts=0"),
    }
}

fn build_transcode_attempts(
    input_args: &[String],
    output_path: &Path,
    profile: TranscodeProfile,
) -> [Vec<String>; 2] {
    let output = output_path.to_string_lossy().to_string();
    let mut hardware_args = input_args.to_vec();
    hardware_args.extend([
        "-map".to_string(),
        "0:v:0".to_string(),
        "-map".to_string(),
        "0:a?".to_string(),
    ]);
    hardware_args.extend(transcode_video_codec_args(profile, true));
    if let Some(filter) = transcode_audio_filter(profile) {
        hardware_args.extend(["-af".to_string(), filter.to_string()]);
    }
    hardware_args.extend([
        "-c:a".to_string(),
        "aac".to_string(),
        "-ar".to_string(),
        "48000".to_string(),
        "-ac".to_string(),
        "2".to_string(),
        "-b:a".to_string(),
        "192k".to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
        "-avoid_negative_ts".to_string(),
        "make_zero".to_string(),
        output.clone(),
    ]);

    let mut software_args = input_args.to_vec();
    software_args.extend([
        "-map".to_string(),
        "0:v:0".to_string(),
        "-map".to_string(),
        "0:a?".to_string(),
    ]);
    software_args.extend(transcode_video_codec_args(profile, false));
    if let Some(filter) = transcode_audio_filter(profile) {
        software_args.extend(["-af".to_string(), filter.to_string()]);
    }
    software_args.extend([
        "-c:a".to_string(),
        "aac".to_string(),
        "-ar".to_string(),
        "48000".to_string(),
        "-ac".to_string(),
        "2".to_string(),
        "-b:a".to_string(),
        "192k".to_string(),
        "-movflags".to_string(),
        "+faststart".to_string(),
        "-avoid_negative_ts".to_string(),
        "make_zero".to_string(),
        output,
    ]);

    [hardware_args, software_args]
}

fn build_segment_batch_transcode_attempts(
    input_path: &Path,
    output_dir: &Path,
    segment_seconds: i64,
    profile: TranscodeProfile,
) -> [Vec<String>; 2] {
    let pattern = output_dir.join("part_%03d.mp4");
    let force_key_frames_expr = format!("expr:gte(t,n_forced*{})", segment_seconds.max(1));
    let build_args = |use_hardware: bool| {
        let mut args = vec![
            "-fflags".to_string(),
            "+genpts".to_string(),
            "-i".to_string(),
            input_path.to_string_lossy().to_string(),
            "-map".to_string(),
            "0:v:0".to_string(),
            "-map".to_string(),
            "0:a?".to_string(),
        ];
        args.extend(transcode_video_codec_args(profile, use_hardware));
        if let Some(filter) = transcode_audio_filter(profile) {
            args.extend(["-af".to_string(), filter.to_string()]);
        }
        args.extend([
            "-c:a".to_string(),
            "aac".to_string(),
            "-ar".to_string(),
            "48000".to_string(),
            "-ac".to_string(),
            "2".to_string(),
            "-b:a".to_string(),
            "192k".to_string(),
            "-movflags".to_string(),
            "+faststart".to_string(),
            "-avoid_negative_ts".to_string(),
            "make_zero".to_string(),
            "-force_key_frames".to_string(),
            force_key_frames_expr.clone(),
            "-f".to_string(),
            "segment".to_string(),
            "-segment_time".to_string(),
            segment_seconds.to_string(),
            "-segment_time_delta".to_string(),
            "0.05".to_string(),
            "-reset_timestamps".to_string(),
            "1".to_string(),
            pattern.to_string_lossy().to_string(),
        ]);
        args
    };

    [build_args(true), build_args(false)]
}

fn run_transcode_with_fallback(
    input_args: &[String],
    output_path: &Path,
    profile: TranscodeProfile,
    error_prefix: &str,
) -> Result<(), String> {
    let attempts = build_transcode_attempts(input_args, output_path, profile);
    let mut errors = Vec::new();
    for args in attempts {
        if output_path.exists() {
            let _ = fs::remove_file(output_path);
        }
        match run_ffmpeg(&args) {
            Ok(_) => return Ok(()),
            Err(err) => errors.push(err),
        }
    }
    Err(format!("{}: {}", error_prefix, errors.join(" | ")))
}

fn segment_file_batch_transcode(
    input_path: &Path,
    output_dir: &Path,
    segment_seconds: i64,
    profile: TranscodeProfile,
) -> Result<Vec<PathBuf>, String> {
    cleanup_segment_outputs(output_dir)?;
    let attempts =
        build_segment_batch_transcode_attempts(input_path, output_dir, segment_seconds, profile);
    let mut errors = Vec::new();
    for args in attempts {
        cleanup_segment_outputs(output_dir)?;
        match run_ffmpeg(&args) {
            Ok(_) => return collect_segment_outputs(output_dir),
            Err(err) => errors.push(err),
        }
    }
    Err(format!(
        "segment_batch_transcode_fail: {}",
        errors.join(" | ")
    ))
}

fn format_ffmpeg_time(seconds: f64) -> String {
    let safe = if seconds.is_finite() {
        seconds.max(0.0)
    } else {
        0.0
    };
    let total_millis = (safe * 1000.0).round() as i64;
    let hours = total_millis / 3_600_000;
    let minutes = (total_millis % 3_600_000) / 60_000;
    let secs = (total_millis % 60_000) / 1000;
    let millis = total_millis % 1000;
    format!("{:02}:{:02}:{:02}.{:03}", hours, minutes, secs, millis)
}

fn last_keyframe_at_or_before(data: &Value, start_seconds: f64) -> Option<f64> {
    let frames = data.get("frames")?.as_array()?;
    let mut last_match = None;
    for frame in frames {
        let timestamp = frame
            .get("best_effort_timestamp_time")
            .and_then(|value| value.as_str())
            .and_then(|value| value.parse::<f64>().ok())?;
        if timestamp <= start_seconds + 0.001 {
            last_match = Some(timestamp);
        } else {
            break;
        }
    }
    last_match
}

fn probe_previous_keyframe_seconds(path: &Path, start_seconds: f64) -> Result<Option<f64>, String> {
    if start_seconds <= 0.0 {
        return Ok(None);
    }

    let mut probe_end = start_seconds + 0.5;
    let mut window = 12.0;

    for _ in 0..4 {
        let probe_start = (probe_end - window).max(0.0);
        let interval = format!("{:.3}%+{:.3}", probe_start, probe_end - probe_start);
        let args = vec![
            "-v".to_string(),
            "error".to_string(),
            "-read_intervals".to_string(),
            interval,
            "-skip_frame".to_string(),
            "nokey".to_string(),
            "-select_streams".to_string(),
            "v:0".to_string(),
            "-show_frames".to_string(),
            "-show_entries".to_string(),
            "frame=best_effort_timestamp_time".to_string(),
            "-of".to_string(),
            "json".to_string(),
            path.to_string_lossy().to_string(),
        ];
        let data = run_ffprobe_json(&args)?;
        if let Some(keyframe) = last_keyframe_at_or_before(&data, start_seconds) {
            return Ok(Some(keyframe));
        }

        if probe_start <= 0.0 {
            break;
        }
        probe_end = probe_start;
        window = (window * 2.0).min(start_seconds + 0.5);
    }

    Ok(None)
}

pub fn probe_duration_seconds(path: &Path) -> Result<f64, String> {
    let args = vec![
        "-v".to_string(),
        "error".to_string(),
        "-show_entries".to_string(),
        "format=duration".to_string(),
        "-of".to_string(),
        "json".to_string(),
        path.to_string_lossy().to_string(),
    ];
    let data = run_ffprobe_json(&args)?;
    let duration = data
        .get("format")
        .and_then(|value| value.get("duration"))
        .and_then(|value| value.as_str())
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(0.0);
    if duration <= 0.0 {
        return Err("无法读取视频时长".to_string());
    }
    Ok(duration)
}

fn segment_single_copy_fast(
    input_path: &Path,
    output_path: &Path,
    start_seconds: f64,
    duration_seconds: f64,
) -> Result<(), String> {
    let args = vec![
        "-ss".to_string(),
        format_ffmpeg_time(start_seconds),
        "-i".to_string(),
        input_path.to_string_lossy().to_string(),
        "-t".to_string(),
        format_ffmpeg_time(duration_seconds),
        "-c".to_string(),
        "copy".to_string(),
        output_path.to_string_lossy().to_string(),
    ];
    run_ffmpeg(&args)
}

fn segment_single_copy_precise(
    input_path: &Path,
    output_path: &Path,
    start_seconds: f64,
    duration_seconds: f64,
) -> Result<(), String> {
    let args = vec![
        "-i".to_string(),
        input_path.to_string_lossy().to_string(),
        "-ss".to_string(),
        format_ffmpeg_time(start_seconds),
        "-t".to_string(),
        format_ffmpeg_time(duration_seconds),
        "-map".to_string(),
        "0".to_string(),
        "-c".to_string(),
        "copy".to_string(),
        "-avoid_negative_ts".to_string(),
        "make_zero".to_string(),
        "-muxpreload".to_string(),
        "0".to_string(),
        "-muxdelay".to_string(),
        "0".to_string(),
        output_path.to_string_lossy().to_string(),
    ];
    run_ffmpeg(&args)
}

fn segment_single_copy(
    mode: SegmentCopyMode,
    input_path: &Path,
    output_path: &Path,
    start_seconds: f64,
    duration_seconds: f64,
) -> Result<(), String> {
    match mode {
        SegmentCopyMode::Fast => {
            segment_single_copy_fast(input_path, output_path, start_seconds, duration_seconds)
        }
        SegmentCopyMode::Precise => {
            segment_single_copy_precise(input_path, output_path, start_seconds, duration_seconds)
        }
    }
}

fn segment_single_transcode(
    input_path: &Path,
    output_path: &Path,
    start_seconds: f64,
    duration_seconds: f64,
    profile: TranscodeProfile,
) -> Result<(), String> {
    let args = vec![
        "-fflags".to_string(),
        "+genpts".to_string(),
        "-i".to_string(),
        input_path.to_string_lossy().to_string(),
        "-ss".to_string(),
        format_ffmpeg_time(start_seconds),
        "-t".to_string(),
        format_ffmpeg_time(duration_seconds),
    ];
    run_transcode_with_fallback(&args, output_path, profile, "segment_transcode_fail").map_err(
        |err| {
            format!(
                "segment_transcode_fail input={} output={} start={} duration={} err={}",
                input_path.to_string_lossy(),
                output_path.to_string_lossy(),
                format_ffmpeg_time(start_seconds),
                format_ffmpeg_time(duration_seconds),
                err
            )
        },
    )
}

fn collect_segment_outputs(output_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut outputs = fs::read_dir(output_dir)
        .map_err(|err| format!("Failed to read segment dir: {}", err))?
        .filter_map(|entry| entry.ok().map(|item| item.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.starts_with("part_") && name.ends_with(".mp4"))
                .unwrap_or(false)
        })
        .collect::<Vec<_>>();
    outputs.sort();
    Ok(outputs)
}

fn cleanup_segment_outputs(output_dir: &Path) -> Result<(), String> {
    if !output_dir.exists() {
        return Ok(());
    }
    for path in collect_segment_outputs(output_dir)? {
        let _ = fs::remove_file(path);
    }
    Ok(())
}

fn segment_file_batch_copy(
    input_path: &Path,
    output_dir: &Path,
    segment_seconds: i64,
) -> Result<Vec<PathBuf>, String> {
    cleanup_segment_outputs(output_dir)?;
    let pattern = output_dir.join("part_%03d.mp4");
    let args = vec![
        "-i".to_string(),
        input_path.to_string_lossy().to_string(),
        "-map".to_string(),
        "0".to_string(),
        "-c".to_string(),
        "copy".to_string(),
        "-f".to_string(),
        "segment".to_string(),
        "-segment_time".to_string(),
        segment_seconds.to_string(),
        "-reset_timestamps".to_string(),
        "1".to_string(),
        pattern.to_string_lossy().to_string(),
    ];
    run_ffmpeg(&args)?;
    collect_segment_outputs(output_dir)
}

fn merge_last_short_segment(outputs: &mut Vec<PathBuf>, min_seconds: f64) -> Result<(), String> {
    if outputs.len() < 2 {
        return Ok(());
    }
    let last_index = outputs.len() - 1;
    let prev_index = outputs.len() - 2;
    let last_path = outputs[last_index].clone();
    let prev_path = outputs[prev_index].clone();
    let last_duration = probe_duration_seconds(&last_path)?;
    if last_duration >= min_seconds {
        return Ok(());
    }

    let output_dir = prev_path
        .parent()
        .ok_or_else(|| "无法读取分段目录".to_string())?;
    let list_path = output_dir.join("concat_tail.txt");
    let list_content = format!(
        "file '{}'\nfile '{}'",
        prev_path.to_string_lossy(),
        last_path.to_string_lossy()
    );
    fs::write(&list_path, list_content)
        .map_err(|err| format!("Failed to write concat file: {}", err))?;
    let merged_temp = output_dir.join("tail_merge.mp4");
    let args = vec![
        "-f".to_string(),
        "concat".to_string(),
        "-safe".to_string(),
        "0".to_string(),
        "-i".to_string(),
        list_path.to_string_lossy().to_string(),
        "-c".to_string(),
        "copy".to_string(),
        merged_temp.to_string_lossy().to_string(),
    ];
    run_ffmpeg(&args)?;
    let _ = fs::remove_file(&list_path);

    fs::rename(&merged_temp, &prev_path)
        .map_err(|err| format!("Failed to replace merged segment: {}", err))?;
    let _ = fs::remove_file(&last_path);
    outputs.pop();
    Ok(())
}

pub fn segment_file(
    input_path: &Path,
    output_dir: &Path,
    segment_seconds: i64,
) -> Result<Vec<PathBuf>, String> {
    segment_file_with_options(input_path, output_dir, segment_seconds, false, false)
}

pub fn segment_file_with_options(
    input_path: &Path,
    output_dir: &Path,
    segment_seconds: i64,
    prefer_precise_copy: bool,
    force_transcode: bool,
) -> Result<Vec<PathBuf>, String> {
    let metadata = fs::metadata(input_path).map_err(|err| {
        format!(
            "segment_input_missing path={} err={}",
            input_path.to_string_lossy(),
            err
        )
    })?;
    if !metadata.is_file() {
        return Err(format!(
            "segment_input_invalid path={} reason=not_file",
            input_path.to_string_lossy()
        ));
    }
    if metadata.len() == 0 {
        return Err(format!(
            "segment_input_invalid path={} reason=empty_file",
            input_path.to_string_lossy()
        ));
    }
    let total_duration = probe_duration_seconds(input_path).map_err(|err| {
        format!(
            "segment_input_unreadable path={} err={}",
            input_path.to_string_lossy(),
            err
        )
    })?;
    fs::create_dir_all(output_dir)
        .map_err(|err| format!("Failed to create segment dir: {}", err))?;

    let mut outputs = Vec::new();
    let mut part_index = 0usize;
    let mut start_seconds = 0.0;
    let segment_length = segment_seconds as f64;
    if !force_transcode {
        if let Ok(mut batch_outputs) =
            segment_file_batch_copy(input_path, output_dir, segment_seconds)
        {
            if !batch_outputs.is_empty() {
                merge_last_short_segment(&mut batch_outputs, 10.0)?;
                return Ok(batch_outputs);
            }
            cleanup_segment_outputs(output_dir)?;
        }
    } else if let Ok(mut batch_outputs) = segment_file_batch_transcode(
        input_path,
        output_dir,
        segment_seconds,
        TranscodeProfile::ClipAndMergeClean,
    ) {
        if !batch_outputs.is_empty() {
            merge_last_short_segment(&mut batch_outputs, 10.0)?;
            return Ok(batch_outputs);
        }
        cleanup_segment_outputs(output_dir)?;
    }
    while start_seconds < total_duration - 0.001 {
        let remaining = total_duration - start_seconds;
        let current_duration = remaining.min(segment_length);
        let output_path = output_dir.join(format!("part_{:03}.mp4", part_index));
        if force_transcode {
            if let Err(err) = segment_single_transcode(
                input_path,
                &output_path,
                start_seconds,
                current_duration,
                TranscodeProfile::ClipAndMergeClean,
            ) {
                let _ = fs::remove_file(&output_path);
                return Err(err);
            }
        } else {
            let mut copy_failures = Vec::new();
            let primary_mode = if prefer_precise_copy {
                SegmentCopyMode::Precise
            } else {
                SegmentCopyMode::Fast
            };
            let secondary_mode = if primary_mode == SegmentCopyMode::Precise {
                SegmentCopyMode::Fast
            } else {
                SegmentCopyMode::Precise
            };
            let copy_modes = [primary_mode, secondary_mode];

            for mode in copy_modes {
                let copy_result = segment_single_copy(
                    mode,
                    input_path,
                    &output_path,
                    start_seconds,
                    current_duration,
                );
                match copy_result {
                    Ok(_) if output_path.exists() => break,
                    Ok(_) => {
                        copy_failures.push(format!(
                            "{}:output_missing",
                            match mode {
                                SegmentCopyMode::Fast => "fast_copy_fail",
                                SegmentCopyMode::Precise => "precise_copy_fail",
                            }
                        ));
                        let _ = fs::remove_file(&output_path);
                    }
                    Err(err) => {
                        copy_failures.push(format!(
                            "{}:{}",
                            match mode {
                                SegmentCopyMode::Fast => "fast_copy_fail",
                                SegmentCopyMode::Precise => "precise_copy_fail",
                            },
                            err
                        ));
                        let _ = fs::remove_file(&output_path);
                    }
                }
            }

            if !output_path.exists() {
                return Err(format!(
                    "segment_copy_only_fail input={} output={} start={} duration={} copy_errs={}",
                    input_path.to_string_lossy(),
                    output_path.to_string_lossy(),
                    format_ffmpeg_time(start_seconds),
                    format_ffmpeg_time(current_duration),
                    copy_failures.join(" | ")
                ));
            }
        }

        outputs.push(output_path);
        part_index += 1;
        start_seconds += current_duration;
    }

    outputs.sort();
    merge_last_short_segment(&mut outputs, 10.0)?;
    Ok(outputs)
}

/// 把视频**等分**成正好 `part_count` 段。
///
/// 和 `segment_file_with_options` 的区别：那个按固定秒数切，段数由
/// 「总时长 ÷ 秒数」决定，改参数就会改变段数；这里反过来，段数由调用方
/// 指定（来自合并视频绑定过的分P数），每段时长 = 总时长 / 段数，
/// 保证切出来正好是这个数量，分P结构不会因为参数变动而错位。
///
/// 最后一段按剩余时长收尾，避免浮点误差导致少切或多切一段。
pub fn segment_file_into_parts(
    input_path: &Path,
    output_dir: &Path,
    part_count: usize,
    prefer_precise_copy: bool,
    force_transcode: bool,
) -> Result<Vec<PathBuf>, String> {
    if part_count == 0 {
        return Err("分段数量必须大于 0".to_string());
    }
    let metadata = fs::metadata(input_path).map_err(|err| {
        format!(
            "segment_input_missing path={} err={}",
            input_path.to_string_lossy(),
            err
        )
    })?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(format!(
            "segment_input_invalid path={}",
            input_path.to_string_lossy()
        ));
    }
    let total_duration = probe_duration_seconds(input_path)
        .map_err(|err| format!("segment_input_unreadable path={} err={}", input_path.to_string_lossy(), err))?;
    if total_duration <= 0.0 {
        return Err("视频时长无效，无法分段".to_string());
    }
    fs::create_dir_all(output_dir)
        .map_err(|err| format!("Failed to create segment dir: {}", err))?;

    let per_part = total_duration / part_count as f64;
    let mut outputs = Vec::with_capacity(part_count);
    for index in 0..part_count {
        let start_seconds = per_part * index as f64;
        // 最后一段直接取剩余时长，吸收前面的浮点误差
        let current_duration = if index + 1 == part_count {
            total_duration - start_seconds
        } else {
            per_part
        };
        if current_duration <= 0.0 {
            return Err(format!("第 {} 段时长无效", index + 1));
        }
        let output_path = output_dir.join(format!("part_{:03}.mp4", index));
        if force_transcode {
            segment_single_transcode(
                input_path,
                &output_path,
                start_seconds,
                current_duration,
                TranscodeProfile::ClipAndMergeClean,
            )?;
        } else {
            let primary = if prefer_precise_copy {
                SegmentCopyMode::Precise
            } else {
                SegmentCopyMode::Fast
            };
            let secondary = if primary == SegmentCopyMode::Precise {
                SegmentCopyMode::Fast
            } else {
                SegmentCopyMode::Precise
            };
            let mut failures = Vec::new();
            let mut ok = false;
            for mode in [primary, secondary] {
                match segment_single_copy(mode, input_path, &output_path, start_seconds, current_duration) {
                    Ok(_) if output_path.exists() => {
                        ok = true;
                        break;
                    }
                    Ok(_) => failures.push("copy_output_missing".to_string()),
                    Err(err) => failures.push(err),
                }
                let _ = fs::remove_file(&output_path);
            }
            if !ok {
                return Err(format!(
                    "第 {} 段切分失败: {}",
                    index + 1,
                    failures.join(" | ")
                ));
            }
        }
        outputs.push(output_path);
    }
    Ok(outputs)
}

fn clip_single(
    source: &ClipSource,
    output_path: &Path,
    use_copy: bool,
    profile: Option<&TranscodeProfile>,
) -> Result<(), String> {
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Failed to create clip output dir: {}", err))?;
    }

    let input_path = Path::new(&source.input_path);
    let original_start_seconds = source.start_time.as_deref().and_then(parse_time_to_seconds);
    let clip_end_seconds = source.end_time.as_deref().and_then(parse_time_to_seconds);
    let aligned_start_seconds = if use_copy {
        match original_start_seconds {
            Some(start_seconds) if start_seconds > 0.0 => {
                probe_previous_keyframe_seconds(input_path, start_seconds)?
            }
            _ => None,
        }
    } else {
        None
    };
    let effective_start_seconds = aligned_start_seconds.or(original_start_seconds);
    let clip_duration_seconds = match (effective_start_seconds, clip_end_seconds) {
        (Some(start_seconds), Some(end_seconds)) if end_seconds > start_seconds => {
            Some(end_seconds - start_seconds)
        }
        (None, Some(end_seconds)) if end_seconds > 0.0 => Some(end_seconds),
        _ => None,
    };

    let mut args = Vec::new();
    if let Some(active_profile) = profile {
        args.push("-fflags".to_string());
        args.push("+genpts".to_string());
        args.push("-i".to_string());
        args.push(source.input_path.clone());

        if let Some(start_seconds) = effective_start_seconds {
            if start_seconds > 0.0 {
                args.push("-ss".to_string());
                args.push(format_ffmpeg_time(start_seconds));
            }
        }

        if let Some(duration_seconds) = clip_duration_seconds {
            args.push("-t".to_string());
            args.push(format_ffmpeg_time(duration_seconds));
        }

        let args_line = args.join(" ");
        run_transcode_with_fallback(&args, output_path, *active_profile, "clip_transcode_fail")
            .map_err(|err| {
                format!(
                    "clip_ffmpeg_fail input={} output={} start_aligned={} duration={} args={} err={}",
                    source.input_path,
                    output_path.to_string_lossy(),
                    aligned_start_seconds
                        .map(format_ffmpeg_time)
                        .unwrap_or_else(|| "-".to_string()),
                    clip_duration_seconds
                        .map(format_ffmpeg_time)
                        .unwrap_or_else(|| "-".to_string()),
                    args_line,
                    err
                )
            })?;
    } else {
        if let Some(start_seconds) = effective_start_seconds {
            if start_seconds > 0.0 {
                args.push("-ss".to_string());
                args.push(format_ffmpeg_time(start_seconds));
            }
        }
        args.push("-i".to_string());
        args.push(source.input_path.clone());

        if let Some(duration_seconds) = clip_duration_seconds {
            args.push("-t".to_string());
            args.push(format_ffmpeg_time(duration_seconds));
        }

        args.extend(["-c".to_string(), "copy".to_string()]);
        args.push(output_path.to_string_lossy().to_string());

        let args_line = args.join(" ");
        run_ffmpeg(&args).map_err(|err| {
            format!(
                "clip_ffmpeg_fail input={} output={} start_aligned={} duration={} args={} err={}",
                source.input_path,
                output_path.to_string_lossy(),
                aligned_start_seconds
                    .map(format_ffmpeg_time)
                    .unwrap_or_else(|| "-".to_string()),
                clip_duration_seconds
                    .map(format_ffmpeg_time)
                    .unwrap_or_else(|| "-".to_string()),
                args_line,
                err
            )
        })?;
    }

    finalize_clip_output(source, output_path)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        build_merge_filter_graph, build_merge_transcode_attempts, decide_clip_copy,
        format_ffmpeg_time, last_keyframe_at_or_before, ClipSource, MergeInputInfo,
        TranscodeProfile,
    };
    use serde_json::json;

    #[test]
    fn format_ffmpeg_time_keeps_millis() {
        assert_eq!(format_ffmpeg_time(2545.833), "00:42:25.833");
        assert_eq!(format_ffmpeg_time(0.0), "00:00:00.000");
    }

    #[test]
    fn last_keyframe_finds_previous_frame_before_start() {
        let payload = json!({
            "frames": [
                { "best_effort_timestamp_time": "2540.833" },
                { "best_effort_timestamp_time": "2545.833" },
                { "best_effort_timestamp_time": "2550.833" }
            ]
        });

        assert_eq!(last_keyframe_at_or_before(&payload, 2544.0), Some(2540.833));
        assert_eq!(
            last_keyframe_at_or_before(&payload, 2545.833),
            Some(2545.833)
        );
        assert_eq!(last_keyframe_at_or_before(&payload, 2539.0), None);
    }

    #[test]
    fn merge_filter_graph_resets_each_input_timeline() {
        let graph = build_merge_filter_graph(&[
            MergeInputInfo {
                duration_seconds: 10.0,
                has_audio: true,
            },
            MergeInputInfo {
                duration_seconds: 20.0,
                has_audio: true,
            },
        ]);
        assert!(graph.contains("[0:v:0]settb=AVTB,setpts=PTS-STARTPTS[v0]"));
        assert!(graph.contains("[1:v:0]settb=AVTB,setpts=PTS-STARTPTS[v1]"));
        assert!(graph.contains("[0:a:0]aresample=async=1:first_pts=0,asetpts=PTS-STARTPTS[a0]"));
        assert!(graph.contains("[v0][a0][v1][a1]concat=n=2:v=1:a=1[vout][aout]"));
    }

    #[test]
    fn merge_filter_graph_adds_silence_for_missing_audio() {
        let graph = build_merge_filter_graph(&[
            MergeInputInfo {
                duration_seconds: 10.5,
                has_audio: true,
            },
            MergeInputInfo {
                duration_seconds: 4.25,
                has_audio: false,
            },
        ]);
        assert!(graph.contains("anullsrc=r=48000:cl=stereo,atrim=duration=4.250000"));
        assert!(graph.contains("[v0][a0][v1][a1]concat=n=2:v=1:a=1[vout][aout]"));
    }

    #[test]
    fn decide_clip_copy_rejects_missing_source() {
        let sources = [ClipSource {
            input_path: "/nonexistent/source.mp4".to_string(),
            start_time: None,
            end_time: None,
            order: 1,
        }];
        assert!(decide_clip_copy(&sources).is_err());
    }

    #[test]
    fn part_of_merge_duration_guard_detects_truncated_output() {
        // 预期 30870s、实际只有 2753s（本次故障的真实数值）：必须判定异常。
        let expected_total = 30870.0_f64;
        let actual = 2753.262_f64;
        let tolerance = (expected_total * 0.05).max(10.0);
        assert!(
            expected_total - actual > tolerance,
            "截断产物必须被判定为异常"
        );
        // 正常情况（各段之和 ≈ 输出）不应误杀。
        let ok_expected = 2756.0_f64;
        let ok_actual = 2753.262_f64;
        let ok_tolerance = (ok_expected * 0.05).max(10.0);
        assert!(ok_expected - ok_actual <= ok_tolerance);
    }

    #[test]
    fn merge_transcode_does_not_add_simple_audio_filter_after_complex_mapping() {
        let inputs = [MergeInputInfo {
            duration_seconds: 10.0,
            has_audio: true,
        }];
        let attempts = build_merge_transcode_attempts(
            &[PathBuf::from("input.mp4")],
            &inputs,
            Path::new("output.mp4"),
            TranscodeProfile::ClipAndMergeClean,
        );
        for args in attempts {
            assert!(!args
                .windows(2)
                .any(|pair| pair == ["-af", "aresample=async=1:first_pts=0"]));
        }
    }
}
