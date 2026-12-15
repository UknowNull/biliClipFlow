import { forwardRef, useEffect, useImperativeHandle, useRef, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { invokeCommand } from "../../lib/tauri";
import { btn } from "./reactionButtons";

// Reaction 评阅的播放器：直接播放整场录播文件（多个文件按场次时间轴首尾相接），
// 底部进度条覆盖整场，拖动时画面跟着变；录播不是浏览器能播的格式（如 flv）时，退回按需生成几分钟预览片段。

const hms = (sec) => {
  const s = Math.max(0, Math.floor(sec || 0));
  return `${String(Math.floor(s / 3600)).padStart(2, "0")}:${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
};
const PLAYABLE = /\.(mp4|m4v|mov)$/i;

const ReactionPlayer = forwardRef(function ReactionPlayer({ roomId, recordIds, sessionSecs, t, onTime }, ref) {
  const [files, setFiles] = useState(null); // null：读取中；[]：不能直接播放
  const [fileIdx, setFileIdx] = useState(0);
  const [preview, setPreview] = useState(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [paused, setPaused] = useState(true);
  const [scrubbing, setScrubbing] = useState(false);
  const [notice, setNotice] = useState(""); // 不能直接播放整场录播的原因
  const videoRef = useRef(null);
  const barRef = useRef(null);
  const pendingSeek = useRef(null); // 切换文件/预览后，加载完要跳到的位置
  const scrubTarget = useRef(null); // 拖动中尚未执行的最新目标（上一次跳转完成后再执行，避免排队卡顿）
  const previewReq = useRef(0);
  const scrubState = useRef(null);
  const initialTarget = useRef(null);
  const onTimeRef = useRef(onTime);
  onTimeRef.current = onTime;

  const direct = Array.isArray(files) && files.length > 0;
  const base = direct ? files[fileIdx]?.offsetStart || 0 : preview?.start || 0;

  useEffect(() => {
    let alive = true;
    setFiles(null);
    setFileIdx(0);
    setPreview(null);
    setError("");
    setNotice("");
    pendingSeek.current = null;
    initialTarget.current = null;
    invokeCommand("reaction_record_files", { roomId, recordIds })
      .then((list) => {
        if (!alive) return;
        const ok = (list || []).length > 0 && list.every((f) => PLAYABLE.test(f.path));
        setFiles(ok ? list : []);
        if (!ok) setNotice("这场录播不是软件内能直接播放的格式");
      })
      .catch((err) => {
        if (!alive) return;
        setFiles([]);
        setNotice(err?.message || "读取录播文件失败");
      });
    return () => {
      alive = false;
    };
  }, [roomId, recordIds.join(",")]);

  // 场次时间 → 文件序号与文件内秒数；落在两个文件的空档里时取后一个文件开头
  const locate = (time) => {
    let idx = files.findIndex((f) => time < f.offsetEnd);
    if (idx < 0) idx = files.length - 1;
    return { idx, at: Math.max(0, time - files[idx].offsetStart) };
  };

  const loadPreview = async (target, play) => {
    const req = ++previewReq.current;
    videoRef.current?.pause();
    setLoading(true);
    setError("");
    try {
      const p = await invokeCommand("anchor_clip_preview", { roomId, recordIds, start: Math.max(0, target - 20), end: target + 300 });
      if (req !== previewReq.current) return;
      pendingSeek.current = { at: Math.max(0, target - p.start), play };
      setPreview(p);
    } catch (err) {
      if (req === previewReq.current) setError(err?.message || "生成预览失败");
    } finally {
      if (req === previewReq.current) setLoading(false);
    }
  };

  // fast：拖动中用关键帧快速定位，松手后再精确定位
  const seek = (time, play = false, fast = false) => {
    onTimeRef.current(time);
    // 录播文件列表还没读到：记下目标，读到后再跳
    if (files === null) {
      initialTarget.current = { time, play };
      return;
    }
    const v = videoRef.current;
    if (!direct) {
      if (preview && v && v.readyState > 0 && time >= preview.start && time < preview.end - 1) {
        v.currentTime = time - preview.start;
        if (play) v.play().catch(() => {});
      } else if (files) {
        loadPreview(time, play);
      }
      return;
    }
    const { idx, at } = locate(time);
    if (idx !== fileIdx || !v || v.readyState === 0) {
      pendingSeek.current = { at, play };
      if (idx !== fileIdx) setFileIdx(idx);
      return;
    }
    if (v.seeking && fast) {
      scrubTarget.current = at;
      return;
    }
    if (fast && typeof v.fastSeek === "function") v.fastSeek(at);
    else v.currentTime = at;
    if (play) v.play().catch(() => {});
  };
  const seekRef = useRef(seek);
  seekRef.current = seek;
  useEffect(() => {
    if (files !== null && initialTarget.current) {
      const { time, play } = initialTarget.current;
      initialTarget.current = null;
      seekRef.current(time, play);
    }
  }, [files]);
  useImperativeHandle(ref, () => ({ seek: (time, play) => seekRef.current(time, play) }));

  const onSeeked = () => {
    const v = videoRef.current;
    if (v && scrubTarget.current != null) {
      const at = scrubTarget.current;
      scrubTarget.current = null;
      if (typeof v.fastSeek === "function") v.fastSeek(at);
      else v.currentTime = at;
    }
  };

  const secAt = (clientX) => {
    const rect = barRef.current?.getBoundingClientRect();
    if (!rect || !rect.width) return 0;
    return Math.min(sessionSecs, Math.max(0, ((clientX - rect.left) / rect.width) * sessionSecs));
  };
  // 预览模式下拖动中只更新进度，松手再生成预览，避免拖一下起几十个剪辑任务
  const scrubTo = (time) => (direct ? seekRef.current(time, false, true) : onTimeRef.current(time));
  const startScrub = (e) => {
    if (!files || e.button !== 0) return;
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    scrubState.current = { wasPlaying: (videoRef.current && !videoRef.current.paused) || !!pendingSeek.current?.play };
    videoRef.current?.pause();
    setScrubbing(true);
    scrubTo(secAt(e.clientX));
  };
  const moveScrub = (e) => {
    if (scrubState.current) scrubTo(secAt(e.clientX));
  };
  const endScrub = (e) => {
    const st = scrubState.current;
    if (!st) return;
    scrubState.current = null;
    scrubTarget.current = null;
    setScrubbing(false);
    seekRef.current(secAt(e.clientX), st.wasPlaying);
  };

  const togglePlay = () => {
    const v = videoRef.current;
    if (!v) {
      seek(t, true);
      return;
    }
    if (v.paused) v.play().catch(() => {});
    else v.pause();
  };

  const src = direct ? files[fileIdx] && convertFileSrc(files[fileIdx].path) : preview && convertFileSrc(preview.path);
  const pct = Math.min(100, Math.max(0, (t / sessionSecs) * 100));

  return (
    <div className="space-y-2">
      <div className="relative aspect-video w-full overflow-hidden rounded-xl bg-[#111318]">
        {src && !error ? (
          <video
            ref={videoRef}
            src={src}
            className="absolute inset-0 h-full w-full cursor-pointer object-contain"
            preload="auto"
            onClick={togglePlay}
            onLoadedMetadata={() => {
              const p = pendingSeek.current;
              const v = videoRef.current;
              if (p && v) {
                v.currentTime = p.at;
                if (p.play) v.play().catch(() => {});
                pendingSeek.current = null;
              }
            }}
            onSeeked={onSeeked}
            onPlay={() => setPaused(false)}
            onPause={() => setPaused(true)}
            onTimeUpdate={(e) => {
              if (!scrubbing && !pendingSeek.current) onTimeRef.current(base + e.currentTarget.currentTime);
            }}
            onEnded={() => {
              // 多文件场次：一个文件播完接着播下一个
              if (direct && fileIdx + 1 < files.length) {
                pendingSeek.current = { at: 0, play: true };
                setFileIdx(fileIdx + 1);
              }
            }}
            onError={(e) => {
              if (!direct) {
                setError("预览播放失败");
                return;
              }
              // 直接播放失败：记下原因并退回预览片段模式，播放器仍可用
              const v = e.currentTarget;
              const reason = v.error ? `错误码 ${v.error.code}${v.error.message ? `：${v.error.message}` : ""}` : "未知错误";
              const url = v.currentSrc || src;
              const at = t;
              fetch(url, { headers: { Range: "bytes=0-1" } })
                .then((r) => `文件访问 HTTP ${r.status}`)
                .catch((err) => `文件访问失败 ${err?.message || err}`)
                .then((access) => setNotice(`整场录播无法直接播放（${reason}；${access}）`));
              setFiles([]);
              loadPreview(at, false);
            }}
          />
        ) : (
          <div className="absolute inset-0 flex items-center justify-center text-sm text-[#C9CDD6]">
            {files === null ? "正在读取录播…" : loading ? "正在生成预览…" : error || "点进度条或时间轴开始播放"}
          </div>
        )}
      </div>
      <div className="flex items-center gap-3">
        <button
          className={`${btn("preview", "md")} w-16`}
          onClick={togglePlay}
          disabled={!files}
        >
          {paused ? "播放" : "暂停"}
        </button>
        <div
          ref={barRef}
          className="relative h-8 flex-1 cursor-pointer touch-none select-none"
          onPointerDown={startScrub}
          onPointerMove={moveScrub}
          onPointerUp={endScrub}
          onPointerCancel={endScrub}
        >
          <div className="absolute inset-x-0 top-1/2 h-1.5 -translate-y-1/2 rounded-full bg-black/10" />
          <div className="absolute left-0 top-1/2 h-1.5 -translate-y-1/2 rounded-full bg-[#1F5BD8]" style={{ width: `${pct}%` }} />
          <div
            className={`absolute top-1/2 h-3.5 w-3.5 -translate-x-1/2 -translate-y-1/2 rounded-full bg-white shadow ring-2 ring-[#1F5BD8] ${scrubbing ? "scale-125" : ""}`}
            style={{ left: `${pct}%` }}
          />
        </div>
        <span className="shrink-0 text-xs tabular-nums text-[var(--muted)]">
          {hms(t)} / {hms(sessionSecs)}
        </span>
      </div>
      {Array.isArray(files) && files.length === 0 ? (
        <div className="text-xs text-[var(--muted)]">{notice || "无法直接播放整场录播"}，跳转时会按需生成几分钟的预览片段</div>
      ) : null}
    </div>
  );
});

export default ReactionPlayer;
