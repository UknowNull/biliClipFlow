import { btn } from "./reactionButtons";
import { useEffect, useLayoutEffect, useRef, useState } from "react";

// Reaction 评阅时间轴：整场直播一条轨道，每个观看区间一个色块。
// 可缩放、拖动色块左右边缘调整起止（紧挨着的两集一起移动分界），点标尺或空白处跳转播放，
// 拖动时靠近播放头会自动吸附。

const pad = (n) => String(n).padStart(2, "0");
const hms = (sec) => {
  const s = Math.max(0, Math.round(sec || 0));
  return `${pad(Math.floor(s / 3600))}:${pad(Math.floor((s % 3600) / 60))}:${pad(s % 60)}`;
};
const STEPS = [5, 10, 30, 60, 120, 300, 600, 1200, 1800, 3600];
const MIN_LEN = 10; // 区间最短 10 秒
const TOUCH = 1.5; // 两段相距不超过这个秒数视为相邻，分界一起拖
const SNAP_PX = 8;
const MAX_PX_PER_SEC = 4;

export default function ReactionTimeline({ items, sessionSecs, t, selectedId, checkedIds, colorOf, labelOf, onSeek, onSelect, onCommit }) {
  const scrollRef = useRef(null);
  const [width, setWidth] = useState(800);
  const [pxPerSec, setPxPerSec] = useState(null); // null = 适配整场
  const [drag, setDrag] = useState(null); // { id, edge, linkId, start, end, linkStart, linkEnd }
  const dragRef = useRef(null);
  const cleanupRef = useRef(null);
  const suppressClick = useRef(false);
  const tRef = useRef(t);
  tRef.current = t;
  const pendingScroll = useRef(null);

  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return undefined;
    const update = () => setWidth(el.clientWidth || 800);
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const fit = Math.max(0.0005, (width - 2) / Math.max(1, sessionSecs));
  const pps = pxPerSec == null ? fit : Math.max(fit, pxPerSec);
  const total = Math.max(width - 2, sessionSecs * pps);
  const x = (sec) => sec * pps;
  const ppsRef = useRef(pps);
  ppsRef.current = pps;
  const step = STEPS.find((s) => s * pps >= 80) || 3600;

  // center=true 时把锚点放到可视区中间（用于"放大到播放头"），否则保持锚点在屏幕上的位置不动
  const zoom = (factor, anchorSec, center = false) => {
    const el = scrollRef.current;
    const cur = ppsRef.current;
    const next = Math.min(MAX_PX_PER_SEC, Math.max(fit, cur * factor));
    const focus = anchorSec ?? (el ? (el.scrollLeft + el.clientWidth / 2) / cur : 0);
    const offset = el ? (center ? el.clientWidth / 2 : focus * cur - el.scrollLeft) : 0;
    if (Math.abs(next - cur) < 1e-9) {
      // 倍率没变（已到上限或整场视图）不会重渲染，直接滚动
      if (el && center) el.scrollLeft = Math.max(0, focus * cur - offset);
      return;
    }
    ppsRef.current = next;
    pendingScroll.current = focus * next - offset;
    setPxPerSec(next <= fit * 1.001 ? null : next);
  };
  // 新宽度提交到 DOM 之后再滚动，锚点才不会跑偏
  useLayoutEffect(() => {
    if (pendingScroll.current != null && scrollRef.current) {
      scrollRef.current.scrollLeft = Math.max(0, pendingScroll.current);
      pendingScroll.current = null;
    }
  });
  // Ctrl/⌘ + 滚轮缩放：React 的 wheel 是被动监听，不能阻止整页缩放，这里用原生监听
  const zoomRef = useRef(zoom);
  zoomRef.current = zoom;
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return undefined;
    const onWheel = (e) => {
      if (!(e.ctrlKey || e.metaKey)) return;
      e.preventDefault();
      const rect = el.getBoundingClientRect();
      zoomRef.current(e.deltaY < 0 ? 1.25 : 0.8, (e.clientX - rect.left + el.scrollLeft) / ppsRef.current);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);
  useEffect(() => () => cleanupRef.current?.(), []);

  // 选中的区间不在可视范围时滚动过去
  useEffect(() => {
    const el = scrollRef.current;
    const item = items.find((i) => i.id === selectedId);
    if (!el || !item) return;
    const a = x(item.startOffset);
    const b = x(item.endOffset);
    if (b < el.scrollLeft || a > el.scrollLeft + el.clientWidth) el.scrollLeft = Math.max(0, a - 40);
  }, [selectedId]);

  const secAt = (clientX) => {
    const el = scrollRef.current;
    const rect = el.getBoundingClientRect();
    return Math.min(sessionSecs, Math.max(0, (clientX - rect.left + el.scrollLeft) / ppsRef.current));
  };

  const sorted = [...items].sort((a, b) => a.startOffset - b.startOffset);
  const neighbours = (item) => {
    const idx = sorted.findIndex((i) => i.id === item.id);
    return { prev: sorted[idx - 1], next: sorted[idx + 1] };
  };

  const startDrag = (event, item, edge) => {
    event.stopPropagation();
    event.preventDefault();
    if (item.status === "SUBMITTED") return;
    const { prev, next } = neighbours(item);
    const link = edge === "start" ? prev : next;
    const linked = link && link.status !== "SUBMITTED" && (edge === "start" ? item.startOffset - link.endOffset : link.startOffset - item.endOffset) <= TOUCH ? link : null;
    const lo = edge === "start" ? (linked ? linked.startOffset + MIN_LEN : prev ? prev.endOffset : 0) : item.startOffset + MIN_LEN;
    const hi = edge === "end" ? (linked ? linked.endOffset - MIN_LEN : next ? next.startOffset : sessionSecs) : item.endOffset - MIN_LEN;
    if (lo > hi) return; // 区间太短，没有可拖的余地
    const state = {
      id: item.id,
      edge,
      start: item.startOffset,
      end: item.endOffset,
      linkId: linked?.id ?? null,
      linkStart: linked?.startOffset,
      linkEnd: linked?.endOffset,
      // 不相邻时不能越过旁边那段
      lo,
      hi,
      moved: false,
    };
    dragRef.current = state;
    setDrag(state);
    onSelect(item.id);

    const move = (e) => {
      const d = dragRef.current;
      let sec = secAt(e.clientX);
      const playhead = tRef.current;
      if (Math.abs(sec - playhead) * ppsRef.current <= SNAP_PX) sec = playhead;
      sec = Math.min(d.hi, Math.max(d.lo, sec));
      const nextState = { ...d, moved: true };
      if (d.edge === "start") {
        nextState.start = sec;
        if (d.linkId != null) nextState.linkEnd = sec;
      } else {
        nextState.end = sec;
        if (d.linkId != null) nextState.linkStart = sec;
      }
      dragRef.current = nextState;
      setDrag(nextState);
    };
    const cleanup = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", cancel);
      cleanupRef.current = null;
    };
    const cancel = () => {
      cleanup();
      dragRef.current = null;
      setDrag(null);
    };
    const up = () => {
      cleanup();
      const d = dragRef.current;
      dragRef.current = null;
      setDrag(null);
      if (!d?.moved) return;
      // 松手处可能落在轨道空白上，吞掉随后的那次点击，避免多跳一次
      suppressClick.current = true;
      setTimeout(() => (suppressClick.current = false), 0);
      const changes = [{ id: d.id, startOffset: d.start, endOffset: d.end }];
      if (d.linkId != null) changes.push({ id: d.linkId, startOffset: d.linkStart, endOffset: d.linkEnd });
      onCommit(changes, d.edge === "start" ? d.start : d.end);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", cancel);
    cleanupRef.current = cleanup;
  };
  const seekAt = (e) => {
    if (suppressClick.current) return;
    onSeek(secAt(e.clientX));
  };

  const boundsOf = (item) => {
    if (drag && drag.id === item.id) return [drag.start, drag.end];
    if (drag && drag.linkId === item.id) return [drag.linkStart, drag.linkEnd];
    return [item.startOffset, item.endOffset];
  };

  const ticks = [];
  for (let s = 0; s <= sessionSecs; s += step) ticks.push(s);

  return (
    <div className="space-y-2">
      <div className="flex items-center gap-2 text-xs text-[var(--muted)]">
        <span>拖动色块左右边缘调整起止，紧挨着的两集会一起移动分界；靠近红色播放头时自动吸附</span>
        <span className="ml-auto flex items-center gap-1">
          <button className={`${btn("preview")} w-7`} title="缩小" onClick={() => zoom(1 / 2)}>
            −
          </button>
          <button className={`${btn("preview")} w-7`} title="放大" onClick={() => zoom(2)}>
            ＋
          </button>
          <button className={btn("preview")} onClick={() => zoom(8, t, true)}>
            放大到播放头
          </button>
          <button className={btn("preview")} onClick={() => setPxPerSec(null)}>
            整场
          </button>
        </span>
      </div>
      <div
        ref={scrollRef}
        className="relative overflow-x-auto overflow-y-hidden rounded-lg border border-black/10 bg-white select-none"
      >
        <div className="relative" style={{ width: total, height: 92 }}>
          {/* 标尺：点击跳转 */}
          <div className="absolute inset-x-0 top-0 h-6 cursor-pointer border-b border-black/10 bg-black/[0.03]" onClick={seekAt}>
            {ticks.map((s) => (
              <span key={s} className="absolute top-0 h-full border-l border-black/15 pl-1 text-[10px] leading-6 text-[var(--muted)] tabular-nums" style={{ left: x(s) }}>
                {hms(s)}
              </span>
            ))}
          </div>
          {/* 轨道：点空白跳转 */}
          <div className="absolute inset-x-0 top-6 bottom-0 cursor-pointer" onClick={seekAt}>
            {sorted.map((item) => {
              const [a, b] = boundsOf(item);
              const w = Math.max(3, x(b) - x(a));
              const active = item.id === selectedId;
              const dropped = item.status === "DROP";
              const locked = item.status === "SUBMITTED";
              return (
                <div
                  key={item.id}
                  className={`absolute top-3 bottom-3 overflow-hidden rounded-md text-white shadow-sm ${active ? "ring-2 ring-[#111318] ring-offset-1" : ""} ${dropped ? "opacity-35" : ""}`}
                  style={{ left: x(a), width: w, background: colorOf(item) }}
                  title={`${labelOf(item)}  ${hms(a)}~${hms(b)}${locked ? "（已投稿，不能调整）" : ""}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    onSelect(item.id, e);
                  }}
                  onDoubleClick={(e) => {
                    e.stopPropagation();
                    onSeek(a);
                  }}
                >
                  <div className="pointer-events-none truncate px-2.5 pt-1.5 text-xs font-semibold">
                    {checkedIds?.has(item.id) ? "☑ " : ""}
                    {labelOf(item)}
                  </div>
                  <div className="pointer-events-none truncate px-2.5 text-[10px] opacity-85 tabular-nums">
                    {hms(a)}~{hms(b)} · {Math.round((b - a) / 60)} 分钟{locked ? " · 已投稿" : dropped ? " · 不要" : ""}
                  </div>
                  {!locked ? (
                    <>
                      <span className="absolute inset-y-0 left-0 w-2 cursor-ew-resize bg-black/25 hover:bg-black/50" onPointerDown={(e) => startDrag(e, item, "start")} />
                      <span className="absolute inset-y-0 right-0 w-2 cursor-ew-resize bg-black/25 hover:bg-black/50" onPointerDown={(e) => startDrag(e, item, "end")} />
                    </>
                  ) : null}
                </div>
              );
            })}
          </div>
          {/* 播放头 */}
          <span className="pointer-events-none absolute top-0 bottom-0 w-0.5 bg-[#B42318]" style={{ left: x(t) }} />
          {drag ? (
            <span
              className="pointer-events-none absolute top-6 z-10 -translate-x-1/2 rounded bg-[#111318] px-1.5 py-0.5 text-[10px] text-white tabular-nums"
              style={{ left: x(drag.edge === "start" ? drag.start : drag.end) }}
            >
              {hms(drag.edge === "start" ? drag.start : drag.end)}
            </span>
          ) : null}
        </div>
      </div>
    </div>
  );
}
