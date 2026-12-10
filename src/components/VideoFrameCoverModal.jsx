import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invokeCommand } from "../lib/tauri";
import {
  COVER_FONTS,
  drawCover,
  ensureCoverFonts,
  layoutBlocks,
  loadImage,
  measureBlock,
  splitCoverText,
} from "../sections/anchor/cover";

const btnCls =
  "h-8 rounded-md border border-black/10 bg-white px-2.5 text-xs text-[var(--ink)] hover:border-black/20 disabled:opacity-40";
const rowCls = "flex items-center justify-between gap-2 text-xs text-[var(--muted)]";

const pad = (n) => String(n).padStart(2, "0");
const hms = (sec) => {
  const s = Math.max(0, Math.floor(sec || 0));
  return `${pad(Math.floor(s / 3600))}:${pad(Math.floor((s % 3600) / 60))}:${pad(s % 60)}`;
};

/**
 * 通用封面二次创作弹窗（新增投稿 / 下载+投稿共用）
 * 1) 支持从已选的任意源视频中切换并随机抽帧（或拖动时间条抽帧）
 * 2) 支持以本地裁剪图 / 现有封面图作为底图进行加字二次创作
 * 3) 文字块交互参考录播管理评阅切片的 CoverEditor（拖动、缩放、旋转、字体、颜色、描边、竖排）
 *
 * videos: Array<{ id, label, sourceTag?, filePath?, bvid?, cid?, startSec?, endSec?, durationHint? }>
 */
export default function VideoFrameCoverModal({
  open,
  videos = [],
  initialImageUrl = "",
  defaultText = "",
  uploading = false,
  onClose,
  onConfirm,
}) {
  const [selectedVideoId, setSelectedVideoId] = useState("");
  const [frameInfo, setFrameInfo] = useState(null); // { time, duration, dataUrl } | null
  const [usingCustomImage, setUsingCustomImage] = useState(false);
  const [img, setImg] = useState(null);
  const [extracting, setExtracting] = useState(false);
  const [errorMsg, setErrorMsg] = useState("");
  const [seekSec, setSeekSec] = useState(0);

  const [spec, setSpec] = useState(() => ({
    version: 1,
    font: COVER_FONTS[0].value,
    blocks: [],
  }));
  const [sel, setSel] = useState(-1);
  const [size, setSize] = useState({ w: 0, h: 0 });

  const frameRef = useRef(null);
  const canvasRef = useRef(null);
  const drag = useRef(null);
  const reqSeq = useRef(0);

  const activeVideo =
    videos.find((v) => v.id === selectedVideoId) || videos[0] || null;

  // 打开弹窗时初始化底图（本地裁剪图二次创作 或 从指定源视频随机抽帧）与初始文字块
  useEffect(() => {
    if (!open) return;
    let alive = true;
    const first = videos[0] || null;
    setSelectedVideoId(first?.id || "");
    setFrameInfo(null);
    setImg(null);
    setErrorMsg("");

    const initialTexts = splitCoverText(
      String(defaultText || "").replace(/^【[^】]*】/, "").trim(),
    );
    const initialBlocks = initialTexts.length > 0 ? layoutBlocks(initialTexts, null) : [];
    setSpec({
      version: 1,
      font: COVER_FONTS[0].value,
      blocks: initialBlocks,
    });
    setSel(initialBlocks.length > 0 ? 0 : -1);

    ensureCoverFonts().catch(() => {});

    const customUrl = String(initialImageUrl || "").trim();
    if (customUrl) {
      setUsingCustomImage(true);
      setExtracting(true);
      loadImage(customUrl)
        .then((loaded) => {
          if (!alive) return;
          setImg(loaded);
        })
        .catch((err) => {
          if (alive) setErrorMsg(err?.message || "加载底图失败");
        })
        .finally(() => {
          if (alive) setExtracting(false);
        });
    } else {
      setUsingCustomImage(false);
      if (first) {
        extractFrame(first, null, () => alive);
      } else {
        setErrorMsg("请先选择要投稿的视频后再抽取视频帧");
      }
    }

    return () => {
      alive = false;
    };
  }, [open, initialImageUrl]);

  const extractFrame = async (video, explicitTime = null, isAlive = () => true) => {
    if (!video) {
      setErrorMsg("请先选择要投稿的视频");
      return;
    }
    const seq = ++reqSeq.current;
    setExtracting(true);
    setErrorMsg("");
    try {
      await ensureCoverFonts();
      const res = await invokeCommand("submission_extract_video_frame", {
        request: {
          filePath: video.filePath || null,
          bvid: video.bvid || null,
          cid: video.cid || null,
          startSec: video.startSec ?? null,
          endSec: video.endSec ?? null,
          time: explicitTime,
          durationHint: video.durationHint ?? null,
        },
      });
      if (!isAlive() || seq !== reqSeq.current) return;
      const loaded = await loadImage(res.dataUrl);
      if (!isAlive() || seq !== reqSeq.current) return;
      setUsingCustomImage(false);
      setFrameInfo(res);
      setSeekSec(Math.round((res.time || 0) * 10) / 10);
      setImg(loaded);
    } catch (err) {
      if (isAlive() && seq === reqSeq.current) {
        setErrorMsg(err?.message || "抽取视频帧失败，请重试");
      }
    } finally {
      if (isAlive() && seq === reqSeq.current) {
        setExtracting(false);
      }
    }
  };

  useEffect(() => {
    if (!open) return undefined;
    const el = frameRef.current;
    if (!el) return undefined;
    const updateSize = () => setSize({ w: el.clientWidth, h: el.clientHeight });
    updateSize();
    const ro = new ResizeObserver(updateSize);
    ro.observe(el);
    return () => ro.disconnect();
  }, [open, frameInfo != null, usingCustomImage]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || !size.w || !size.h) return;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = Math.round(size.w * dpr);
    canvas.height = Math.round(size.h * dpr);
    drawCover(canvas.getContext("2d"), canvas.width, canvas.height, img, spec);
  }, [spec, img, size]);

  if (!open) return null;

  const blocks = spec.blocks || [];
  const block = blocks[sel];
  const setBlock = (i, patch) =>
    setSpec((prev) => ({
      ...prev,
      blocks: (prev.blocks || []).map((b, k) => (k === i ? { ...b, ...patch } : b)),
    }));

  const pct = (ev) => {
    const r = frameRef.current.getBoundingClientRect();
    return {
      x: ((ev.clientX - r.left) / r.width) * 100,
      y: ((ev.clientY - r.top) / r.height) * 100,
      r,
    };
  };

  const onPointerDown = (ev, i, mode, below = false) => {
    ev.stopPropagation();
    ev.preventDefault();
    setSel(i);
    const p = pct(ev);
    const b = blocks[i];
    const cx = p.r.left + (b.x / 100) * p.r.width;
    const cy = p.r.top + (b.y / 100) * p.r.height;
    drag.current = {
      mode,
      i,
      p,
      b,
      cx,
      cy,
      below,
      dist: Math.hypot(ev.clientX - cx, ev.clientY - cy) || 1,
    };
    frameRef.current.setPointerCapture(ev.pointerId);
  };

  const onPointerMove = (ev) => {
    const d = drag.current;
    if (!d) return;
    const p = pct(ev);
    if (d.mode === "move") {
      setBlock(d.i, {
        x: Math.min(100, Math.max(0, d.b.x + p.x - d.p.x)),
        y: Math.min(100, Math.max(0, d.b.y + p.y - d.p.y)),
      });
    } else if (d.mode === "scale") {
      const dist = Math.hypot(ev.clientX - d.cx, ev.clientY - d.cy);
      setBlock(d.i, {
        size: Math.round(Math.min(320, Math.max(20, (d.b.size * dist) / d.dist))),
      });
    } else if (d.mode === "rotate") {
      const deg =
        (Math.atan2(ev.clientY - d.cy, ev.clientX - d.cx) * 180) / Math.PI +
        (d.below ? -90 : 90);
      setBlock(d.i, { rotate: Math.round(((deg + 540) % 360) - 180) });
    }
  };

  const onPointerUp = () => {
    drag.current = null;
  };

  // 画布比例：本地裁剪图（通常 16:10）按其真实比例展示与导出，视频帧按 16:9 展示与导出
  const canvasRatio =
    usingCustomImage && img?.naturalWidth > 0 && img?.naturalHeight > 0
      ? img.naturalWidth / img.naturalHeight
      : 16 / 9;

  const handleConfirm = async () => {
    if (!img || uploading || extracting) return;
    await ensureCoverFonts();
    let outW = 1920;
    let outH = 1080;
    if (usingCustomImage && img.naturalWidth > 0 && img.naturalHeight > 0) {
      outW = Math.max(960, Math.min(1920, img.naturalWidth));
      outH = Math.round(outW / (img.naturalWidth / img.naturalHeight));
    }
    const canvas = document.createElement("canvas");
    canvas.width = outW;
    canvas.height = outH;
    drawCover(canvas.getContext("2d"), outW, outH, img, spec);
    const dataUrl = canvas.toDataURL("image/jpeg", 0.92);
    await onConfirm?.({ dataUrl, width: outW, height: outH });
  };

  const modal = (
    <div className="fixed inset-0 z-[120] flex items-center justify-center bg-black/50 p-4 backdrop-blur-xs">
      <div className="flex max-h-[92vh] w-full max-w-[940px] flex-col overflow-hidden rounded-2xl bg-white shadow-2xl ring-1 ring-black/10">
        {/* 顶部标题栏 */}
        <div className="flex items-center justify-between border-b border-black/10 px-5 py-3">
          <div>
            <h3 className="text-base font-semibold text-[var(--ink)]">
              {usingCustomImage ? "封面二次创作（本地裁剪图）" : "从视频帧制作封面"}
            </h3>
            <p className="text-xs text-[var(--muted)]">
              {usingCustomImage
                ? "在裁剪后的图片上自由添加、拖动、缩放、旋转封面文字，也可切换为从源视频抽帧"
                : "可任选一个已选源视频随机截取视频帧，并在视频帧上添加、拖动、缩放、旋转封面文字"}
            </p>
          </div>
          <button
            type="button"
            className="h-8 rounded-lg border border-black/10 bg-white px-3 text-xs text-[var(--ink)] hover:border-black/20"
            onClick={onClose}
            disabled={uploading}
          >
            关闭
          </button>
        </div>

        {/* 主体区域：左画布 + 右编辑面板 */}
        <div className="grid min-h-0 flex-1 grid-cols-1 gap-4 overflow-y-auto p-5 lg:grid-cols-[minmax(0,1fr)_316px]">
          {/* 左侧：源视频选择 + 交互画布 + 随机换帧/时间微调 */}
          <div className="space-y-3">
            {videos.length > 0 ? (
              <div className="flex flex-wrap items-center gap-2 rounded-lg bg-black/[0.03] px-3 py-2">
                <span className="flex-none text-xs font-medium text-[var(--muted)]">
                  抽帧源视频
                </span>
                <select
                  className="h-8 min-w-[200px] flex-1 rounded-md border border-black/10 bg-white px-2 text-xs text-[var(--ink)]"
                  value={activeVideo?.id || ""}
                  disabled={extracting}
                  onChange={(e) => {
                    const next = videos.find((v) => v.id === e.target.value);
                    setSelectedVideoId(e.target.value);
                    if (next) extractFrame(next, null);
                  }}
                >
                  {videos.map((v, idx) => (
                    <option key={v.id} value={v.id}>
                      {idx + 1}. {v.sourceTag ? `[${v.sourceTag}] ` : ""}
                      {v.label}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  className="h-8 rounded-md bg-[#1F5BD8] px-3 text-xs font-semibold text-white hover:bg-[#1F4FB8] disabled:opacity-50"
                  disabled={extracting || !activeVideo}
                  onClick={() => extractFrame(activeVideo, null)}
                >
                  {extracting
                    ? "抽帧中…"
                    : usingCustomImage
                      ? "改用该视频随机抽帧"
                      : "随机换一帧"}
                </button>
              </div>
            ) : null}

            <div
              ref={frameRef}
              className="relative w-full select-none overflow-hidden rounded-xl bg-[#111318] ring-1 ring-black/10"
              style={{ aspectRatio: `${canvasRatio}` }}
              onPointerDown={() => setSel(-1)}
              onPointerMove={onPointerMove}
              onPointerUp={onPointerUp}
            >
              <canvas ref={canvasRef} className="absolute inset-0 h-full w-full" />
              {!img && !extracting ? (
                <div className="absolute inset-0 flex items-center justify-center text-xs text-white/70">
                  {errorMsg || "点击「随机换一帧」抽取视频画面"}
                </div>
              ) : null}
              {extracting ? (
                <div className="absolute inset-0 flex items-center justify-center bg-black/45 text-xs font-medium text-white">
                  {usingCustomImage ? "正在加载底图…" : "正在从所选源视频抽取画面帧…"}
                </div>
              ) : null}
              {img && size.w
                ? blocks.map((b, i) => {
                    const m = measureBlock(spec, b, size.w, size.h);
                    const active = i === sel;
                    const below = b.y - m.h / 2 < 8;
                    return (
                      <div
                        key={i}
                        className={`absolute cursor-move ${
                          active
                            ? "outline outline-2 outline-[#1F5BD8]"
                            : "hover:outline hover:outline-1 hover:outline-white/70"
                        }`}
                        style={{
                          left: `${b.x}%`,
                          top: `${b.y}%`,
                          width: `${m.w}%`,
                          height: `${m.h}%`,
                          transform: `translate(-50%, -50%) rotate(${b.rotate || 0}deg)`,
                        }}
                        onPointerDown={(ev) => onPointerDown(ev, i, "move")}
                      >
                        {active ? (
                          <>
                            <span
                              className="absolute -bottom-1.5 -right-1.5 h-3 w-3 cursor-nwse-resize rounded-sm border border-white bg-[#1F5BD8]"
                              onPointerDown={(ev) => onPointerDown(ev, i, "scale")}
                            />
                            <span
                              className={`absolute ${
                                below ? "-bottom-6" : "-top-6"
                              } left-1/2 h-3 w-3 -translate-x-1/2 cursor-grab rounded-full border border-white bg-[#1F5BD8]`}
                              title="拖动旋转"
                              onPointerDown={(ev) => onPointerDown(ev, i, "rotate", below)}
                            />
                          </>
                        ) : null}
                      </div>
                    );
                  })
                : null}
            </div>

            {!usingCustomImage && frameInfo?.duration ? (
              <div className="flex items-center gap-2 rounded-lg bg-black/[0.03] px-3 py-2 text-xs text-[var(--muted)]">
                <span>帧位置</span>
                <span className="font-mono text-[var(--ink)]">{hms(seekSec)}</span>
                <input
                  type="range"
                  min={0}
                  max={Math.max(1, Math.floor(frameInfo.duration))}
                  step={0.5}
                  value={Math.min(frameInfo.duration, seekSec)}
                  disabled={extracting}
                  onChange={(e) => setSeekSec(Number(e.target.value))}
                  onMouseUp={() => extractFrame(activeVideo, seekSec)}
                  onTouchEnd={() => extractFrame(activeVideo, seekSec)}
                  className="flex-1 accent-[#1F5BD8]"
                />
                <span className="font-mono">{hms(frameInfo.duration)}</span>
              </div>
            ) : null}

            {errorMsg ? (
              <div className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-xs text-amber-800">
                {errorMsg}
              </div>
            ) : null}
          </div>

          {/* 右侧：与 CoverEditor 一致的文字排版与样式编辑面板 */}
          <div className="space-y-3">
            <div className="flex flex-wrap gap-2">
              <select
                className="h-8 rounded-md border border-black/10 bg-white px-2 text-xs"
                value={spec.font}
                onChange={(e) => setSpec((prev) => ({ ...prev, font: e.target.value }))}
              >
                {COVER_FONTS.map((f) => (
                  <option key={f.value} value={f.value}>
                    {f.label}
                  </option>
                ))}
              </select>
              <button
                type="button"
                className={btnCls}
                onClick={() => {
                  const nextBlk = { ...layoutBlocks(["新文字"], null)[0], y: 50 };
                  setSpec((prev) => ({ ...prev, blocks: [...(prev.blocks || []), nextBlk] }));
                  setSel(blocks.length);
                }}
              >
                新增文字块
              </button>
              <button
                type="button"
                className={btnCls}
                disabled={blocks.length === 0}
                onClick={() =>
                  setSpec((prev) => ({
                    ...prev,
                    blocks: layoutBlocks(
                      blocks.map((b) => b.text),
                      null,
                      blocks,
                    ),
                  }))
                }
              >
                重新排版
              </button>
              <button
                type="button"
                className={btnCls}
                disabled={blocks.length === 0}
                onClick={() => {
                  setSpec((prev) => ({ ...prev, blocks: [] }));
                  setSel(-1);
                }}
              >
                清空文字
              </button>
            </div>

            {block ? (
              <div className="space-y-2.5 rounded-xl bg-black/[0.03] p-3">
                <label className={rowCls}>
                  <span>文字</span>
                  <input
                    className="h-8 flex-1 rounded-md border border-black/10 bg-white px-2 text-sm text-[var(--ink)]"
                    value={block.text}
                    onChange={(e) => setBlock(sel, { text: e.target.value })}
                  />
                </label>
                <div className="grid grid-cols-2 gap-2">
                  <label className={rowCls}>
                    <span>文字颜色</span>
                    <input
                      type="color"
                      className="h-8 w-11 rounded border border-black/10 bg-white p-0.5"
                      value={block.fill}
                      onChange={(e) => setBlock(sel, { fill: e.target.value.toUpperCase() })}
                    />
                  </label>
                  <label className={rowCls}>
                    <span>描边颜色</span>
                    <input
                      type="color"
                      className="h-8 w-11 rounded border border-black/10 bg-white p-0.5"
                      value={block.stroke}
                      onChange={(e) => setBlock(sel, { stroke: e.target.value.toUpperCase() })}
                    />
                  </label>
                  <label className={rowCls}>
                    <span>字号 {block.size}</span>
                    <input
                      type="range"
                      min={20}
                      max={320}
                      className="w-20 accent-[#1F5BD8]"
                      value={block.size}
                      onChange={(e) => setBlock(sel, { size: Number(e.target.value) })}
                    />
                  </label>
                  <label className={rowCls}>
                    <span>描边 {block.strokeWidth}</span>
                    <input
                      type="range"
                      min={0}
                      max={30}
                      className="w-20 accent-[#1F5BD8]"
                      value={block.strokeWidth}
                      onChange={(e) => setBlock(sel, { strokeWidth: Number(e.target.value) })}
                    />
                  </label>
                  <label className={rowCls}>
                    <span>旋转 {block.rotate || 0}°</span>
                    <input
                      type="range"
                      min={-180}
                      max={180}
                      className="w-20 accent-[#1F5BD8]"
                      value={block.rotate || 0}
                      onChange={(e) => setBlock(sel, { rotate: Number(e.target.value) })}
                    />
                  </label>
                  <button
                    type="button"
                    className={btnCls}
                    onClick={() => setBlock(sel, { vertical: !block.vertical })}
                  >
                    {block.vertical ? "改为横排" : "改为竖排"}
                  </button>
                  <button
                    type="button"
                    className="col-span-2 h-8 rounded-md border border-[#E5B4AE] bg-white px-2.5 text-xs text-[#B42318] hover:bg-red-50"
                    onClick={() => {
                      setSpec((prev) => ({
                        ...prev,
                        blocks: (prev.blocks || []).filter((_, k) => k !== sel),
                      }));
                      setSel(-1);
                    }}
                  >
                    删除这个文字块
                  </button>
                </div>
              </div>
            ) : (
              <div className="rounded-xl bg-black/[0.03] p-3 text-xs leading-relaxed text-[var(--muted)]">
                点画面上的文字块选中后修改：拖动移动，拖右下角方块缩放，拖蓝色圆点旋转，也可点「新增文字块」添加标题文字。
              </div>
            )}
          </div>
        </div>

        {/* 底部提交栏 */}
        <div className="flex items-center justify-end gap-2 border-t border-black/10 px-5 py-3">
          <button
            type="button"
            className="h-9 rounded-lg border border-black/10 bg-white px-4 text-xs font-semibold text-[var(--ink)]"
            onClick={onClose}
            disabled={uploading}
          >
            取消
          </button>
          <button
            type="button"
            className="h-9 rounded-lg bg-[#1F5BD8] px-5 text-xs font-semibold text-white hover:bg-[#1F4FB8] disabled:opacity-50"
            disabled={!img || extracting || uploading}
            onClick={handleConfirm}
          >
            {uploading ? "正在上传封面…" : "确认并使用此封面"}
          </button>
        </div>
      </div>
    </div>
  );

  return createPortal(modal, document.body);
}
