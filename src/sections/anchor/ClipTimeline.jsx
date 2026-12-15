import { useEffect, useMemo, useRef, useState } from "react";

const HEAD_W = 96;
const PAD_L = 10;

const pad = (n) => String(n).padStart(2, "0");
const hms = (sec) => {
  const s = Math.max(0, Math.floor(sec || 0));
  return `${pad(Math.floor(s / 3600))}:${pad(Math.floor((s % 3600) / 60))}:${pad(s % 60)}`;
};
const hmsTenth = (sec) => `${hms(sec)}.${Math.floor(((Math.max(0, sec) || 0) % 1) * 10)}`;
const durText = (sec) => {
  const s = Math.round(sec);
  return s >= 60 ? `${Math.floor(s / 60)} 分 ${s % 60} 秒` : `${s} 秒`;
};
const norm = (s) => String(s || "").replace(/[^一-龥a-zA-Z0-9]/g, "");

/**
 * 浅色专业多轨时间轴剪辑组件（biliClipFlow 视觉风格 + NLE 多轨拖拽交互 + 轨内字幕编辑）
 * 支持：大范围缩放 (2–80 px/s)、标尺/播放头原地 Scrub、切片左右 Trim 与整体平移、
 * 字幕句块拖拽改时间/双击改字/前后插入/删除/勾选增减切片范围。
 */
export default function ClipTimeline({
  clip,
  b,
  cs,
  ce,
  t,
  playing,
  videoError,
  lines,
  nowLine,
  starts,
  ends,
  evidence = [],
  changed,
  dirty,
  stale,
  refining,
  status,
  canUndo,
  canRedo,
  editing,
  TimeInput,
  onTogglePlay,
  onSeek,
  onPlayFrom,
  onScrubLive,
  onScrubEnd,
  onSetBounds,
  onPushUndo,
  onUndo,
  onRedo,
  onResetBounds,
  onSave,
  onRefineOne,
  onOpenFile,
  onRemoveClip,
  onSetEditing,
  onToggleCue,
  onSaveCueEdit,
  onSetCueTime,
  onStartInsert,
  onCommitInsert,
  onDeleteCue,
}) {
  const span = Math.max(10, ce - cs);
  const [pxPerSec, setPxPerSec] = useState(12);
  const [snapOn, setSnapOn] = useState(true);
  const [snapSec, setSnapSec] = useState(null);
  const [dragTip, setDragTip] = useState(null);
  const [selCueKey, setSelCueKey] = useState(null);
  const [cueDragPreview, setCueDragPreview] = useState(null); // { key, start, end }

  const scrollRef = useRef(null);
  const rulerRef = useRef(null);

  // 切换切片时自动适配缩放并将切片居中显示
  useEffect(() => {
    setSelCueKey(null);
    const box = scrollRef.current;
    if (!box) return;
    const visW = Math.max(360, box.clientWidth - HEAD_W);
    const clipDur = Math.max(8, clip.endOffset - clip.startOffset);
    const ideal = Math.max(4, Math.min(36, Math.round(visW / (clipDur * 1.9))));
    setPxPerSec(ideal);
    requestAnimationFrame(() => {
      const targetX = (clip.startOffset - cs) * ideal - visW * 0.22;
      if (scrollRef.current) scrollRef.current.scrollLeft = Math.max(0, targetX);
    });
  }, [clip.id]);

  // 当前操作的字幕句：优先已手动选中或正在编辑的句，否则跟随当前播放句
  const activeCue = useMemo(() => {
    const key = editing?.key || selCueKey;
    if (key) {
      const found = lines.find((l) => l.key === key);
      if (found) return found;
    }
    return nowLine || lines.find((l) => l.end > b.s && l.start < b.e) || lines[0] || null;
  }, [editing?.key, selCueKey, lines, nowLine, b.s, b.e]);

  const tlW = Math.max(680, Math.ceil(span * pxPerSec) + 40);

  // 时间标尺刻度（适配 2–80 px/s 大范围缩放）
  const ticks = useMemo(() => {
    let step = 30;
    if (pxPerSec >= 56) step = 1;
    else if (pxPerSec >= 32) step = 2;
    else if (pxPerSec >= 16) step = 5;
    else if (pxPerSec >= 9) step = 10;
    else if (pxPerSec >= 5) step = 15;
    const first = Math.ceil(cs / step) * step;
    const list = [];
    for (let s = first; s <= ce; s += step) list.push(s);
    return list;
  }, [cs, ce, pxPerSec]);

  // 动态步长波形条，保证高倍率放大时也铺满全轴且不卡顿
  const waveData = useMemo(() => {
    const totalW = Math.max(40, span * pxPerSec);
    const barStep = Math.max(4, Math.ceil(totalW / 1600));
    const count = Math.floor(totalW / barStep);
    const bars = [];
    for (let i = 0; i < count; i++) {
      const sec = cs + (i * barStep) / pxPerSec;
      const hit = lines.find((l) => sec >= l.start && sec <= l.end);
      const wave = hit
        ? Math.round(34 + ((Math.sin(i * 1.7 + (hit.streamer ? 0.5 : 1.9)) + 1) * (hit.streamer ? 30 : 20)))
        : Math.round(8 + ((Math.cos(i * 0.85) + 1) * 7));
      bars.push({ sec, h: Math.min(96, wave), active: Boolean(hit) });
    }
    return { bars, barStep };
  }, [cs, span, pxPerSec, lines]);

  // 字幕气口吸附点
  const findSnap = (sec) => {
    if (!snapOn) return { t: sec, snapped: false };
    const threshold = Math.max(0.15, 8 / pxPerSec);
    let best = null;
    let bestD = threshold;
    for (const l of lines) {
      for (const pt of [l.start, l.end]) {
        const d = Math.abs(pt - sec);
        if (d < bestD) {
          bestD = d;
          best = pt;
        }
      }
    }
    return best != null ? { t: best, snapped: true } : { t: sec, snapped: false };
  };

  // 围绕当前播放头平滑缩放
  const applyZoom = (nextPx) => {
    const clamped = Math.max(2, Math.min(80, Math.round(nextPx)));
    setPxPerSec(clamped);
    requestAnimationFrame(() => {
      const box = scrollRef.current;
      if (!box) return;
      const visW = box.clientWidth - HEAD_W;
      box.scrollLeft = Math.max(0, (t - cs) * clamped - visW * 0.4);
    });
  };

  // 支持 Ctrl/⌘ + 滚轮缩放时间轴
  const handleWheel = (ev) => {
    if (!ev.ctrlKey && !ev.metaKey) return;
    ev.preventDefault();
    const factor = ev.deltaY < 0 ? 1.2 : 0.84;
    applyZoom(pxPerSec * factor);
  };

  // 标尺与金色播放头原地 Scrub
  const scrubFromClientX = (clientX) => {
    const r = rulerRef.current?.getBoundingClientRect();
    if (!r) return cs;
    const sec = Math.max(cs, Math.min(ce, cs + (clientX - r.left - PAD_L) / pxPerSec));
    const rounded = Math.round(sec * 10) / 10;
    onScrubLive(rounded);
    return rounded;
  };

  const startScrub = (ev) => {
    ev.preventDefault();
    let lastSec = scrubFromClientX(ev.clientX);
    const onMove = (m) => {
      lastSec = scrubFromClientX(m.clientX);
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      onScrubEnd(lastSec);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  // 切片块左右手柄 Trim
  const startTrim = (ev, side) => {
    ev.stopPropagation();
    ev.preventDefault();
    onPushUndo();
    const startX = ev.clientX;
    const origS = b.s;
    const origE = b.e;
    let latestS = origS;
    let latestE = origE;

    const onMove = (m) => {
      const delta = (m.clientX - startX) / pxPerSec;
      if (side === "left") {
        let v = Math.max(cs, Math.min(origE - 3, origS + delta));
        const sn = findSnap(v);
        if (sn.snapped && sn.t <= origE - 3) {
          v = sn.t;
          setSnapSec(v);
        } else {
          setSnapSec(null);
        }
        latestS = Math.round(v * 10) / 10;
        onSetBounds({ s: latestS }, { recordUndo: false });
        onScrubLive(latestS);
      } else {
        let v = Math.min(ce, Math.max(origS + 3, origE + delta));
        const sn = findSnap(v);
        if (sn.snapped && sn.t >= origS + 3) {
          v = sn.t;
          setSnapSec(v);
        } else {
          setSnapSec(null);
        }
        latestE = Math.round(v * 10) / 10;
        onSetBounds({ e: latestE }, { recordUndo: false });
        onScrubLive(latestE);
      }
      setDragTip({
        x: m.clientX,
        y: m.clientY,
        text: `${side === "left" ? "切片起点" : "切片终点"} ${hmsTenth(side === "left" ? latestS : latestE)} · 时长 ${durText(latestE - latestS)}`,
      });
    };

    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      setSnapSec(null);
      setDragTip(null);
      onScrubEnd(side === "left" ? latestS : latestE);
    };

    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  // 切片块整体平移
  const startMoveBlock = (ev) => {
    if (ev.target.dataset?.trim) return;
    ev.preventDefault();
    const startX = ev.clientX;
    const origS = b.s;
    const origE = b.e;
    const widthDur = origE - origS;
    let moved = false;
    let latestS = origS;

    const onMove = (m) => {
      if (Math.abs(m.clientX - startX) < 3 && !moved) return;
      if (!moved) {
        onPushUndo();
        moved = true;
      }
      let ns = Math.max(cs, Math.min(ce - widthDur, origS + (m.clientX - startX) / pxPerSec));
      const sn = findSnap(ns);
      if (sn.snapped && sn.t + widthDur <= ce) {
        ns = sn.t;
        setSnapSec(ns);
      } else {
        setSnapSec(null);
      }
      latestS = Math.round(ns * 10) / 10;
      const latestE = Math.round((latestS + widthDur) * 10) / 10;
      onSetBounds({ s: latestS, e: latestE }, { recordUndo: false });
      setDragTip({
        x: m.clientX,
        y: m.clientY,
        text: `平移切片 ${hmsTenth(latestS)} – ${hmsTenth(latestE)}`,
      });
    };

    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      setSnapSec(null);
      setDragTip(null);
      if (moved) onSeek(latestS);
    };

    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  // 单句字幕左右手柄拖拽修改起止时间
  const startCueTrim = (ev, cue, side) => {
    ev.stopPropagation();
    ev.preventDefault();
    setSelCueKey(cue.key);
    const startX = ev.clientX;
    const origS = cue.start;
    const origE = cue.end;
    let nextS = origS;
    let nextE = origE;

    const onMove = (m) => {
      const delta = (m.clientX - startX) / pxPerSec;
      if (side === "left") {
        nextS = Math.round(Math.max(cs, Math.min(origE - 0.25, origS + delta)) * 10) / 10;
      } else {
        nextE = Math.round(Math.min(ce, Math.max(origS + 0.25, origE + delta)) * 10) / 10;
      }
      setCueDragPreview({ key: cue.key, start: nextS, end: nextE });
      setDragTip({
        x: m.clientX,
        y: m.clientY,
        text: `字幕${side === "left" ? "开始" : "结束"} ${hmsTenth(side === "left" ? nextS : nextE)}`,
      });
    };

    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      setCueDragPreview(null);
      setDragTip(null);
      if (Math.abs(nextS - origS) >= 0.05 || Math.abs(nextE - origE) >= 0.05) {
        onSetCueTime?.(cue, { start: nextS, end: nextE });
      }
    };

    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  const fitCurrentClip = () => {
    const box = scrollRef.current;
    if (!box) return;
    const visW = Math.max(360, box.clientWidth - HEAD_W);
    const ideal = Math.max(3, Math.min(60, Math.round(visW / (Math.max(6, b.e - b.s) * 1.6))));
    setPxPerSec(ideal);
    requestAnimationFrame(() => {
      if (scrollRef.current) {
        scrollRef.current.scrollLeft = Math.max(0, (b.s - cs) * ideal - visW * 0.2);
      }
    });
  };

  const phLeft = HEAD_W + PAD_L + Math.max(0, Math.min(span, t - cs)) * pxPerSec;
  const origLeft = PAD_L + Math.max(0, clip.startOffset - cs) * pxPerSec;
  const origWidth = Math.max(6, (clip.endOffset - clip.startOffset) * pxPerSec);
  const curLeft = PAD_L + Math.max(0, b.s - cs) * pxPerSec;
  const curWidth = Math.max(24, (b.e - b.s) * pxPerSec);
  const highlight = clip.signals?.highlightTime;

  const activeZone = activeCue ? (activeCue.end <= b.s ? "before" : activeCue.start >= b.e ? "after" : "in") : null;

  return (
    <div className="flex flex-none flex-col overflow-hidden rounded-2xl bg-white shadow-sm ring-1 ring-black/5">
      {/* 顶部播控与 NLE 工具栏 */}
      <div className="flex flex-wrap items-center gap-1.5 border-b border-black/[0.06] bg-[#fafbfc] px-3 py-2">
        <button className="h-8 rounded-lg bg-[#16181D] px-3 text-xs font-medium text-white disabled:opacity-40" disabled={!!videoError} onClick={onTogglePlay}>
          {playing ? "暂停" : "播放"}
        </button>
        <button className="h-8 rounded-lg border border-black/10 bg-white px-2.5 text-xs hover:border-black/20" onClick={() => onSeek(Math.max(cs, t - 5))}>
          −5 秒
        </button>
        <button className="h-8 rounded-lg border border-black/10 bg-white px-2.5 text-xs hover:border-black/20" onClick={() => onSeek(Math.min(ce, t + 5))}>
          +5 秒
        </button>
        <button className="h-8 rounded-lg border border-black/10 bg-white px-2.5 text-xs hover:border-black/20" onClick={() => onPlayFrom(b.s)}>
          从起点播放
        </button>
        {Number.isFinite(highlight) && highlight >= b.s && highlight < b.e ? (
          <button className="h-8 rounded-lg border border-[#1F5BD8] bg-white px-2.5 text-xs text-[#1F5BD8] hover:bg-[#EEF3FF]" title={`看点 ${hms(highlight)}，提前 3 秒播放`} onClick={() => onPlayFrom(Math.max(b.s, highlight - 3))}>
            看爆点
          </button>
        ) : null}
        <button className="h-8 rounded-lg border border-black/10 bg-white px-2.5 text-xs hover:border-black/20" onClick={() => onPlayFrom(Math.max(b.s, b.e - 8))}>
          听结尾 8 秒
        </button>

        <span className="mx-0.5 h-4 w-px bg-black/10" />

        <button className="h-7 rounded-md border border-black/10 bg-white px-2 text-xs hover:border-black/20 disabled:opacity-40" disabled={!canUndo} title="撤销边界修改 (⌘Z)" onClick={onUndo}>
          ↶ 撤销
        </button>
        <button className="h-7 rounded-md border border-black/10 bg-white px-2 text-xs hover:border-black/20 disabled:opacity-40" disabled={!canRedo} title="重做边界修改 (⇧⌘Z)" onClick={onRedo}>
          ↷ 重做
        </button>
        <button className="h-7 rounded-md border border-black/10 bg-white px-2 text-xs hover:border-black/20" title="将播放头设为起点 (I)" onClick={() => onSetBounds({ s: Math.round(t * 10) / 10 })}>
          设起点 (I)
        </button>
        <button className="h-7 rounded-md border border-black/10 bg-white px-2 text-xs hover:border-black/20" title="将播放头设为终点 (O)" onClick={() => onSetBounds({ e: Math.round(t * 10) / 10 })}>
          设终点 (O)
        </button>
        <button
          className={`h-7 rounded-md border px-2 text-xs ${snapOn ? "border-[#1F5BD8] bg-[#EEF3FF] font-semibold text-[#1F4FB8]" : "border-black/10 bg-white text-[var(--muted)]"}`}
          title="拖动边界时自动吸附到字幕句首尾"
          onClick={() => setSnapOn((v) => !v)}
        >
          字幕吸附：{snapOn ? "开" : "关"}
        </button>

        {/* 大范围缩放控制（2–80 px/s，支持 ⌘/Ctrl + 滚轮） */}
        <div className="ml-auto flex items-center gap-1">
          <button className="h-7 w-7 rounded-md border border-black/10 bg-white text-xs font-bold hover:border-black/20" title="缩小时间轴" onClick={() => applyZoom(pxPerSec * 0.72)}>
            −
          </button>
          <input
            type="range"
            min={2}
            max={80}
            step={1}
            value={pxPerSec}
            onChange={(e) => applyZoom(Number(e.target.value))}
            title="拖动缩放时间轴（支持 ⌘/Ctrl + 滚轮）"
            className="w-28 accent-[#1F5BD8]"
          />
          <button className="h-7 w-7 rounded-md border border-black/10 bg-white text-xs font-bold hover:border-black/20" title="放大时间轴" onClick={() => applyZoom(pxPerSec * 1.35)}>
            +
          </button>
          <span className="w-11 text-right font-mono text-[10.5px] text-[var(--muted)]">{pxPerSec}px/s</span>
          <button className="ml-1 h-7 rounded-md border border-black/10 bg-white px-2 text-xs hover:border-black/20" onClick={fitCurrentClip}>
            适配切片
          </button>
        </div>
      </div>

      {/* 浅色三轨时间轴区（切片区间 / 音频波形 / 可编辑字幕句块） */}
      <div ref={scrollRef} onWheel={handleWheel} className="relative overflow-x-auto overflow-y-hidden bg-[#f8f9fb]">
        <div className="relative min-w-full" style={{ width: `${HEAD_W + tlW}px` }}>
          {/* 贯穿全轨的琥珀金播放头 */}
          <div className="pointer-events-none absolute bottom-0 top-0 z-30 w-0.5 bg-[#F2A900]" style={{ left: `${phLeft}px` }}>
            <div
              onMouseDown={startScrub}
              title="拖动定位播放位置"
              className="pointer-events-auto absolute -left-[6px] top-0 h-[14px] w-[14px] cursor-ew-resize bg-[#F2A900]"
              style={{ clipPath: "polygon(0 0, 100% 0, 50% 100%)" }}
            />
          </div>

          {/* 字幕气口吸附参考线 */}
          {snapSec != null ? (
            <div className="pointer-events-none absolute bottom-0 top-0 z-20 w-[1.5px] bg-[#1F5BD8]" style={{ left: `${HEAD_W + PAD_L + (snapSec - cs) * pxPerSec}px` }} />
          ) : null}

          {/* 时间标尺 */}
          <div className="flex h-[26px] items-stretch border-b border-black/[0.08] bg-[#f1f3f7]">
            <div className="sticky left-0 z-20 flex w-[96px] flex-none items-center justify-between border-r border-black/[0.08] bg-[#f4f6fa] px-2 text-[11px] font-semibold tabular-nums text-[#1F4FB8]">
              {hmsTenth(t)}
            </div>
            <div
              ref={rulerRef}
              onMouseDown={startScrub}
              className="relative h-[26px] flex-none cursor-pointer select-none"
              style={{
                width: `${tlW}px`,
                backgroundImage: "repeating-linear-gradient(90deg, rgba(0,0,0,0.12) 0 1px, transparent 1px 24px)",
              }}
            >
              {ticks.map((sec) => (
                <span key={sec} className="pointer-events-none absolute top-1 translate-x-[3px] text-[10px] tabular-nums text-[#6b7280]" style={{ left: `${PAD_L + (sec - cs) * pxPerSec}px` }}>
                  {hms(sec)}
                </span>
              ))}
            </div>
          </div>

          {/* S1 切片区间轨 */}
          <div className="flex h-[40px] items-stretch border-b border-black/[0.06]">
            <div className="sticky left-0 z-20 flex w-[96px] flex-none items-center justify-between border-r border-black/[0.08] bg-[#f4f6fa] px-2 text-[11px] font-semibold text-[#4b5563]">
              <span>切片区间</span>
              <span className="text-[10px] font-normal text-[#1F5BD8]">拖边缘</span>
            </div>
            <div className="relative h-full flex-none" style={{ width: `${tlW}px` }}>
              <div
                className="pointer-events-none absolute bottom-1.5 top-1.5 rounded-md border border-dashed border-[#9ca3af] bg-black/[0.025]"
                style={{ left: `${origLeft}px`, width: `${origWidth}px` }}
                title={`AI 原始边界 ${hms(clip.startOffset)} – ${hms(clip.endOffset)}`}
              />
              <div
                onMouseDown={startMoveBlock}
                className="absolute bottom-1 top-1 z-10 flex cursor-grab select-none items-center justify-between rounded-[7px] border-[1.5px] border-[#1F5BD8] bg-[#1F5BD8]/15 px-3 shadow-sm active:cursor-grabbing"
                style={{ left: `${curLeft}px`, width: `${curWidth}px` }}
              >
                <div
                  data-trim="left"
                  onMouseDown={(ev) => startTrim(ev, "left")}
                  title="拖动调整切片起点"
                  className="absolute -bottom-px -left-px -top-px z-20 flex w-[10px] cursor-ew-resize items-center justify-center rounded-l-[6px] bg-[#1F5BD8] transition-colors hover:bg-[#1443a8]"
                >
                  <span className="h-3.5 w-0.5 rounded-full bg-white/85" />
                </div>
                <span className="truncate text-[11.5px] font-semibold tabular-nums text-[#1F4FB8]">
                  当前切片 · {hms(b.s)} – {hms(b.e)}（{durText(b.e - b.s)}）
                </span>
                <div
                  data-trim="right"
                  onMouseDown={(ev) => startTrim(ev, "right")}
                  title="拖动调整切片终点"
                  className="absolute -bottom-px -right-px -top-px z-20 flex w-[10px] cursor-ew-resize items-center justify-center rounded-r-[6px] bg-[#1F5BD8] transition-colors hover:bg-[#1443a8]"
                >
                  <span className="h-3.5 w-0.5 rounded-full bg-white/85" />
                </div>
              </div>
            </div>
          </div>

          {/* A1 音频波形轨 */}
          <div className="flex h-[30px] items-stretch border-b border-black/[0.06]">
            <div className="sticky left-0 z-20 flex w-[96px] flex-none items-center justify-between border-r border-black/[0.08] bg-[#f4f6fa] px-2 text-[11px] font-semibold text-[#4b5563]">
              <span>音频波形</span>
              <span className="text-[10px] font-normal text-[var(--muted)]">气口</span>
            </div>
            <div className="relative h-full flex-none" style={{ width: `${tlW}px` }}>
              <div className="pointer-events-none absolute inset-y-1 flex items-center" style={{ left: `${PAD_L}px`, width: `${span * pxPerSec}px` }}>
                {waveData.bars.map((bar, idx) => {
                  const inClip = bar.sec >= b.s && bar.sec <= b.e;
                  return (
                    <span
                      key={idx}
                      className="flex-none rounded-[1px]"
                      style={{
                        width: `${Math.max(2, waveData.barStep - 1)}px`,
                        marginRight: "1px",
                        height: `${bar.h}%`,
                        background: inClip ? (bar.active ? "#4a7be0" : "#9db5e8") : bar.active ? "#9db5e8" : "#d5dce8",
                      }}
                    />
                  );
                })}
              </div>
            </div>
          </div>

          {/* T1 可编辑字幕句块轨（单击选中、双击改字、拖边缘改时间） */}
          <div className="flex h-[44px] items-stretch">
            <div className="sticky left-0 z-20 flex w-[96px] flex-none items-center justify-between border-r border-black/[0.08] bg-[#f4f6fa] px-2 text-[11px] font-semibold text-[#4b5563]">
              <span>字幕编辑</span>
              <span className="text-[10px] font-normal text-[var(--muted)]">双击改</span>
            </div>
            <div className="relative h-full flex-none" style={{ width: `${tlW}px` }}>
              {lines.map((l, idx) => {
                const preview = cueDragPreview && cueDragPreview.key === l.key ? cueDragPreview : null;
                const lStart = preview ? preview.start : l.start;
                const lEnd = preview ? preview.end : l.end;
                const zone = lEnd <= b.s ? "before" : lStart >= b.e ? "after" : "in";
                const isNow = nowLine === l;
                const isSel = activeCue?.key === l.key;
                const isEvidence = zone === "in" && evidence.some((e) => norm(l.text).includes(e));
                const left = PAD_L + Math.max(0, lStart - cs) * pxPerSec;
                const width = Math.max(20, (Math.min(ce, lEnd) - Math.max(cs, lStart)) * pxPerSec - 2);
                const cls =
                  zone === "in"
                    ? "border-[#9eb8f2] bg-[#dce6fb] font-medium text-[#1F4FB8]"
                    : zone === "after"
                      ? "border-[#a9d9be] bg-[#e1f2e8] text-[#1F7A45]"
                      : "border-[#d5d9e0] bg-[#eef0f3] text-[#5b6170]";
                return (
                  <div
                    key={l.key || idx}
                    onClick={() => {
                      setSelCueKey(l.key);
                      onSeek(l.start);
                    }}
                    onDoubleClick={(ev) => {
                      ev.stopPropagation();
                      setSelCueKey(l.key);
                      onSetEditing?.({ key: l.key, text: l.text });
                    }}
                    title={`${hmsTenth(lStart)} – ${hmsTenth(lEnd)} ${l.text}\n单击选中跳转 · 双击改字 · 拖动左右边缘改时间`}
                    className={`absolute bottom-1 top-1 flex cursor-pointer select-none items-center gap-1 overflow-visible rounded border px-2 text-left text-[11px] ${cls} ${
                      isSel ? "z-20 ring-2 ring-[#1F5BD8]" : isNow ? "z-10 outline outline-2 outline-[#F2A900]" : ""
                    }`}
                    style={{ left: `${left}px`, width: `${width}px` }}
                  >
                    {isSel ? (
                      <div
                        onMouseDown={(ev) => startCueTrim(ev, l, "left")}
                        title="拖动调整这句字幕开始时间"
                        className="absolute -bottom-px -left-px -top-px z-30 w-[6px] cursor-ew-resize rounded-l bg-[#1F5BD8]/80 hover:bg-[#1F5BD8]"
                      />
                    ) : null}
                    <span className="truncate">
                      {l.text}
                    </span>
                    {l.edited && width > 56 ? <span className="flex-none rounded bg-white/80 px-1 text-[9px] text-[#1F4FB8]">改</span> : null}
                    {isEvidence && width > 68 ? <span className="flex-none rounded bg-[#FFF3E6] px-1 text-[9px] text-[#9A4A0C]">证</span> : null}
                    {isSel ? (
                      <div
                        onMouseDown={(ev) => startCueTrim(ev, l, "right")}
                        title="拖动调整这句字幕结束时间"
                        className="absolute -bottom-px -right-px -top-px z-30 w-[6px] cursor-ew-resize rounded-r bg-[#1F5BD8]/80 hover:bg-[#1F5BD8]"
                      />
                    ) : null}
                  </div>
                );
              })}
            </div>
          </div>
        </div>
      </div>

      {/* 轨内字幕快捷编辑条（完整承接原右侧字幕栏的改字、改时间、前后插入、删除、勾选增减） */}
      {activeCue ? (
        <div className="flex flex-col gap-1.5 border-t border-black/[0.06] bg-[#f7f9fc] px-3 py-2 text-xs">
          <div className="flex flex-wrap items-center gap-1.5">
            <label className="flex cursor-pointer items-center gap-1.5 text-[11.5px] font-medium text-[var(--ink)]" title={activeZone === "in" ? "取消勾选：从切片中移除这句" : "勾选：把这句加入切片"}>
              <input
                type="checkbox"
                checked={activeZone === "in"}
                onChange={() => onToggleCue?.(activeCue)}
                className="h-3.5 w-3.5 cursor-pointer accent-[#1F5BD8]"
              />
              <span>纳入切片</span>
            </label>
            <span className={`rounded px-1.5 py-px text-[10.5px] ${activeCue.streamer ? "bg-[#EAF1FF] text-[#1F4FB8]" : "bg-black/5 text-[var(--muted)]"}`}>
              {activeCue.streamer ? "主播" : "原片"}
            </span>
            <span className="font-mono text-[10.5px] text-[var(--muted)]">
              {hmsTenth(activeCue.start)} – {hmsTenth(activeCue.end)}
            </span>
            <span className="max-w-[260px] truncate font-medium text-[var(--ink)]" title={activeCue.text}>
              「{activeCue.text}」
            </span>
            {activeCue.edited ? (
              <span className="rounded bg-[#EAF1FF] px-1.5 py-px text-[10px] text-[#1F4FB8]" title={`识别原文：${activeCue.orig}`}>
                已改
              </span>
            ) : null}

            <div className="ml-auto flex flex-wrap items-center gap-1">
              <button className="h-6 rounded border border-black/10 bg-white px-2 text-[11px] hover:border-black/20" onClick={() => onSetEditing?.({ key: activeCue.key, text: activeCue.text })}>
                改文字
              </button>
              <button className="h-6 rounded border border-black/10 bg-white px-2 text-[11px] hover:border-black/20" onClick={() => onSetEditing?.({ key: activeCue.key, mode: "time" })}>
                改时间
              </button>
              <button className="h-6 rounded border border-black/10 bg-white px-2 text-[11px] hover:border-black/20" onClick={() => onStartInsert?.(activeCue, "above")}>
                ↑ 前插
              </button>
              <button className="h-6 rounded border border-black/10 bg-white px-2 text-[11px] hover:border-black/20" onClick={() => onStartInsert?.(activeCue, "below")}>
                ↓ 后插
              </button>
              <button className="h-6 rounded border border-black/10 bg-white px-2 text-[11px] hover:border-black/20" onClick={() => onSetBounds({ s: activeCue.start })}>
                从这句开始
              </button>
              <button className="h-6 rounded border border-black/10 bg-white px-2 text-[11px] hover:border-black/20" onClick={() => onSetBounds({ e: activeCue.end })}>
                到这句结束
              </button>
              <button className="h-6 rounded border border-[#E5B4AE] bg-white px-2 text-[11px] text-[#B42318] hover:bg-red-50" onClick={() => onDeleteCue?.(activeCue)}>
                删句
              </button>
            </div>
          </div>

          {/* 展开态：改文字 */}
          {editing?.key === activeCue.key && !editing.mode ? (
            <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
              <input
                autoFocus
                value={editing.text}
                onChange={(ev) => onSetEditing?.({ key: activeCue.key, text: ev.target.value })}
                onKeyDown={(ev) => {
                  if (ev.key === "Escape") onSetEditing?.(null);
                  if (ev.key === "Enter") onSaveCueEdit?.(activeCue, editing.text);
                }}
                className="h-7 min-w-[240px] flex-1 rounded-md border border-[#1F5BD8] bg-white px-2 text-xs text-[var(--ink)]"
              />
              <button className="h-7 rounded-md bg-[#1F5BD8] px-2.5 text-xs font-semibold text-white" onClick={() => onSaveCueEdit?.(activeCue, editing.text)}>
                保存字幕
              </button>
              {activeCue.edited ? (
                <button className="h-7 rounded-md border border-black/10 bg-white px-2 text-xs" onClick={() => onSaveCueEdit?.(activeCue, null)}>
                  恢复原文
                </button>
              ) : null}
              <button className="h-7 rounded-md border border-black/10 bg-white px-2 text-xs" onClick={() => onSetEditing?.(null)}>
                取消
              </button>
            </div>
          ) : null}

          {/* 展开态：改单句时间 */}
          {editing?.key === activeCue.key && editing.mode === "time" ? (
            <div className="flex flex-wrap items-center gap-2 pt-0.5 text-[11px] text-[var(--muted)]">
              {[
                ["开始", "start"],
                ["结束", "end"],
              ].map(([label, k]) => (
                <span key={k} className="flex items-center gap-1">
                  {label}
                  <TimeInput value={activeCue[k]} onCommit={(v) => onSetCueTime?.(activeCue, { [k]: v })} />
                  {[-0.1, 0.1].map((d) => (
                    <button key={d} className="h-7 rounded-md border border-black/10 bg-white px-1.5 text-[var(--ink)]" onClick={() => onSetCueTime?.(activeCue, { [k]: activeCue[k] + d })}>
                      {d > 0 ? "+0.1" : "−0.1"}
                    </button>
                  ))}
                </span>
              ))}
              <button className="h-7 rounded-md border border-black/10 bg-white px-2.5 text-[var(--ink)]" onClick={() => onSetEditing?.(null)}>
                完成
              </button>
            </div>
          ) : null}

          {/* 展开态：前方/后方插入新字幕 */}
          {editing?.key === activeCue.key && editing.mode === "insert" ? (
            <div className="flex flex-wrap items-center gap-1.5 pt-0.5 text-[11px] text-[var(--muted)]">
              <span>{editing.where === "above" ? "前方插入" : "后方插入"}</span>
              <input
                autoFocus
                value={editing.text}
                placeholder="输入新字幕，回车保存"
                onChange={(ev) => onSetEditing?.({ ...editing, text: ev.target.value })}
                onKeyDown={(ev) => {
                  if (ev.key === "Escape") onSetEditing?.(null);
                  if (ev.key === "Enter") {
                    ev.preventDefault();
                    onCommitInsert?.();
                  }
                }}
                className="h-7 min-w-[200px] flex-1 rounded-md border border-[#1F5BD8] bg-white px-2 text-xs text-[var(--ink)]"
              />
              <span>开始</span>
              <TimeInput value={editing.start} onCommit={(v) => onSetEditing?.({ ...editing, start: v })} />
              <span>结束</span>
              <TimeInput value={editing.end} onCommit={(v) => onSetEditing?.({ ...editing, end: v })} />
              <button className="h-7 rounded-md bg-[#1F5BD8] px-2.5 font-semibold text-white" onClick={() => onCommitInsert?.()}>
                保存
              </button>
              <button className="h-7 rounded-md border border-black/10 bg-white px-2 text-[var(--ink)]" onClick={() => onSetEditing?.(null)}>
                取消
              </button>
            </div>
          ) : null}
        </div>
      ) : null}

      {/* 底部精确微调与保存操作栏 */}
      <div className="flex flex-wrap items-center gap-2 border-t border-black/[0.06] bg-white px-3 py-2">
        {[
          ["起点", b.s, "s", starts],
          ["终点", b.e, "e", ends],
        ].map(([label, value, key, list]) => (
          <div key={key} className="flex flex-wrap items-center gap-1 rounded-lg bg-black/[0.04] px-2 py-1 text-xs">
            <span className="text-[var(--muted)]">{label}</span>
            <TimeInput value={value} onCommit={(v) => onSetBounds({ [key]: v })} />
            {[-1, 1].map((d) => (
              <button
                key={d}
                className="h-7 rounded-md border border-black/10 bg-white px-1.5 text-xs tabular-nums hover:border-black/20"
                onClick={() => onSetBounds({ [key]: Math.max(0, Math.round((value + d) * 10) / 10) })}
              >
                {d > 0 ? "+1s" : "−1s"}
              </button>
            ))}
            <button
              className="h-7 rounded-md border border-black/10 bg-white px-2 text-xs hover:border-black/20"
              onClick={() => {
                const v = list.filter((x) => x < value - 0.05).pop();
                if (v != null) onSetBounds({ [key]: v });
              }}
            >
              ←前句
            </button>
            <button
              className="h-7 rounded-md border border-black/10 bg-white px-2 text-xs hover:border-black/20"
              onClick={() => {
                const v = list.find((x) => x > value + 0.05);
                if (v != null) onSetBounds({ [key]: v });
              }}
            >
              后句→
            </button>
          </div>
        ))}

        {changed ? (
          <span className="rounded-md bg-[#FFF3E6] px-2 py-0.5 text-xs text-[#9A4A0C]">
            已调整，原始 {hms(clip.startOffset)} – {hms(clip.endOffset)}
          </span>
        ) : null}

        <span className={`text-xs ${dirty || stale ? "text-[#9A4A0C]" : "text-[var(--muted)]"}`}>
          {dirty ? "有未保存的改动" : stale ? "边界已保存，投稿时会按新边界重新生成" : status === "FAILED" ? "上次剪辑失败" : ""}
        </span>

        <div className="ml-auto flex flex-wrap items-center gap-1.5">
          <button className="h-8 rounded-lg border border-black/10 bg-white px-2.5 text-xs hover:border-black/20 disabled:opacity-40" disabled={!changed} onClick={onResetBounds}>
            还原边界
          </button>
          <button className="h-8 rounded-lg bg-[#1F5BD8] px-3.5 text-xs font-semibold text-white hover:bg-[#1F4FB8] disabled:opacity-40" disabled={!dirty} onClick={onSave}>
            保存
          </button>
          <button
            className="h-8 rounded-lg border border-[#1F5BD8] bg-white px-2.5 text-xs text-[#1F5BD8] hover:bg-[#EEF3FF] disabled:opacity-40"
            disabled={refining || dirty}
            title="让 AI 结合本条前后的字幕重新选定起止（不满意当前边界时使用）"
            onClick={onRefineOne}
          >
            {refining ? "AI 重提中…" : "AI 重提边界"}
          </button>
          <button className="h-8 rounded-lg border border-black/10 bg-white px-2.5 text-xs hover:border-black/20" onClick={onOpenFile}>
            打开切片
          </button>
          <button className="h-8 rounded-lg border border-[#E5B4AE] bg-white px-2.5 text-xs text-[#B42318] hover:bg-red-50" onClick={onRemoveClip}>
            删除
          </button>
        </div>
      </div>

      {/* 拖拽时的精确时间悬浮气泡 */}
      {dragTip ? (
        <div
          className="pointer-events-none fixed z-50 rounded-md bg-[#16181D] px-2 py-1 font-mono text-[11px] text-white shadow-lg"
          style={{ left: `${Math.min(window.innerWidth - 210, dragTip.x + 12)}px`, top: `${Math.max(10, dragTip.y - 34)}px` }}
        >
          {dragTip.text}
        </div>
      ) : null}
    </div>
  );
}
