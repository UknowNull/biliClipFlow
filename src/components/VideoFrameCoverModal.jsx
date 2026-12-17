import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invokeCommand } from "../lib/tauri";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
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
  aspectRatio = 16 / 9,
  uploading = false,
  onClose,
  onConfirm,
}) {
  const [selectedVideoId, setSelectedVideoId] = useState("");
  const [frameInfo, setFrameInfo] = useState(null); // { time, duration, dataUrl } | null
  const [usingCustomImage, setUsingCustomImage] = useState(false);
  const [fitMode, setFitMode] = useState("cover");
  const [img, setImg] = useState(null);
  const [extracting, setExtracting] = useState(false);
  const [livePreviewLoading, setLivePreviewLoading] = useState(false);
  const [errorMsg, setErrorMsg] = useState("");
  const [seekSec, setSeekSec] = useState(0);
  const [textRemoveMode, setTextRemoveMode] = useState(false);
  const [textBoxes, setTextBoxes] = useState([]);
  const [textBoxDraft, setTextBoxDraft] = useState(null);
  const [inpaintEngines, setInpaintEngines] = useState([]);
  const [inpaintEngine, setInpaintEngine] = useState("");
  const [inpaintBusy, setInpaintBusy] = useState(false);
  const [importingModel, setImportingModel] = useState(false);
  const [inpaintMessage, setInpaintMessage] = useState("");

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
  const seekTimerRef = useRef(null);
  const latestSeekRef = useRef(0);
  const boxDragRef = useRef(null);

  const activeVideo =
    videos.find((v) => v.id === selectedVideoId) || videos[0] || null;

  // 打开弹窗时初始化底图（本地裁剪图二次创作 或 从指定源视频随机抽帧）与初始文字块
  useEffect(() => {
    if (!open) return;
    let alive = true;
    if (seekTimerRef.current) {
      clearTimeout(seekTimerRef.current);
      seekTimerRef.current = null;
    }
    const first = videos[0] || null;
    setSelectedVideoId(first?.id || "");
    setFrameInfo(null);
    setImg(null);
    setFitMode("cover");
    setExtracting(false);
    setLivePreviewLoading(false);
    setErrorMsg("");
    setTextRemoveMode(false);
    setTextBoxes([]);
    setTextBoxDraft(null);
    setInpaintMessage("");
    setInpaintBusy(false);
    setImportingModel(false);
    invokeCommand("submission_inpaint_engines")
      .then((list) => {
        if (!alive) return;
        const engines = Array.isArray(list) ? list : [];
        setInpaintEngines(engines);
        setInpaintEngine((prev) =>
          engines.some((item) => item.id === prev && item.available)
            ? prev
            : engines.find((item) => item.available)?.id || "",
        );
      })
      .catch(() => {});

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
          const sourceRatio =
            loaded.naturalWidth > 0 && loaded.naturalHeight > 0
              ? loaded.naturalWidth / loaded.naturalHeight
              : aspectRatio;
          const mismatch = Math.abs(sourceRatio - aspectRatio) / aspectRatio > 0.02;
          setFitMode(mismatch ? "contain" : "cover");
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
      if (seekTimerRef.current) {
        clearTimeout(seekTimerRef.current);
        seekTimerRef.current = null;
      }
    };
  }, [open, initialImageUrl]);

  const extractFrame = async (
    video,
    explicitTime = null,
    isAlive = () => true,
    options = {},
  ) => {
    const { silent = false } = options;
    if (!video) {
      if (!silent) setErrorMsg("请先选择要投稿的视频");
      return;
    }
    if (!silent && seekTimerRef.current) {
      clearTimeout(seekTimerRef.current);
      seekTimerRef.current = null;
    }
    const seq = ++reqSeq.current;
    if (silent) {
      setLivePreviewLoading(true);
    } else {
      setLivePreviewLoading(false);
      setExtracting(true);
      setErrorMsg("");
    }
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
      if (!silent) {
        setSeekSec(Math.round((res.time || 0) * 10) / 10);
        setTextBoxes([]);
        setTextBoxDraft(null);
        setInpaintMessage("");
      }
      setImg(loaded);
    } catch (err) {
      if (isAlive() && seq === reqSeq.current && !silent) {
        setErrorMsg(err?.message || "抽取视频帧失败，请重试");
      }
    } finally {
      if (isAlive() && seq === reqSeq.current) {
        if (silent) {
          setLivePreviewLoading(false);
        } else {
          setExtracting(false);
        }
      }
    }
  };

  const clearSeekTimer = () => {
    if (seekTimerRef.current) {
      clearTimeout(seekTimerRef.current);
      seekTimerRef.current = null;
    }
  };

  const scheduleSeekPreview = (video, value) => {
    latestSeekRef.current = value;
    reqSeq.current += 1;
    clearSeekTimer();
    seekTimerRef.current = setTimeout(() => {
      seekTimerRef.current = null;
      extractFrame(video, latestSeekRef.current, () => true, { silent: true });
    }, 140);
  };

  const handleSeekChange = (event) => {
    const value = Number(event.target.value);
    setSeekSec(value);
    latestSeekRef.current = value;
    scheduleSeekPreview(activeVideo, value);
  };

  const handleSeekCommit = () => {
    clearSeekTimer();
    extractFrame(activeVideo, latestSeekRef.current, () => true, { silent: true });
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
    drawCover(
      canvas.getContext("2d"),
      canvas.width,
      canvas.height,
      img,
      spec,
      fitMode,
    );
  }, [fitMode, spec, img, size]);

  if (!open) return null;

  const clamp01 = (value) => Math.min(1, Math.max(0, value));
  const bytesToBase64 = (bytes) => {
    let binary = "";
    const chunk = 0x8000;
    for (let i = 0; i < bytes.length; i += chunk) {
      binary += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
    }
    return btoa(binary);
  };
  const base64ToBytes = (raw) => {
    const binary = atob(String(raw || ""));
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i += 1) {
      bytes[i] = binary.charCodeAt(i);
    }
    return bytes;
  };
  const boxPoint = (event) => {
    const rect = frameRef.current.getBoundingClientRect();
    return {
      x: clamp01((event.clientX - rect.left) / rect.width),
      y: clamp01((event.clientY - rect.top) / rect.height),
    };
  };
  const handleBoxPointerDown = (event) => {
    if (!textRemoveMode || inpaintBusy || !img) return;
    event.preventDefault();
    event.stopPropagation();
    const point = boxPoint(event);
    boxDragRef.current = { pointerId: event.pointerId };
    event.currentTarget.setPointerCapture?.(event.pointerId);
    setTextBoxDraft({ x1: point.x, y1: point.y, x2: point.x, y2: point.y });
  };
  const handleBoxPointerMove = (event) => {
    if (!boxDragRef.current || boxDragRef.current.pointerId !== event.pointerId) return;
    const point = boxPoint(event);
    setTextBoxDraft((prev) =>
      prev ? { ...prev, x2: point.x, y2: point.y } : prev,
    );
  };
  const handleBoxPointerUp = (event) => {
    if (!boxDragRef.current || boxDragRef.current.pointerId !== event.pointerId) return;
    boxDragRef.current = null;
    event.currentTarget.releasePointerCapture?.(event.pointerId);
    const point = boxPoint(event);
    setTextBoxDraft((prev) => {
      if (!prev) return null;
      const x = Math.min(prev.x1, point.x);
      const y = Math.min(prev.y1, point.y);
      const w = Math.abs(point.x - prev.x1);
      const h = Math.abs(point.y - prev.y1);
      if (w > 0.004 && h > 0.004) {
        setTextBoxes((boxes) => [...boxes, { x, y, width: w, height: h }]);
      }
      return null;
    });
  };
  const renderBaseCanvasForInpaint = () => {
    if (!img) return null;
    let outW = 1920;
    if (usingCustomImage && img.naturalWidth > 0 && img.naturalHeight > 0) {
      outW = Math.max(960, Math.min(1920, img.naturalWidth));
    }
    const outH = Math.round(outW / aspectRatio);
    const canvas = document.createElement("canvas");
    canvas.width = outW;
    canvas.height = outH;
    const ctx = canvas.getContext("2d");
    drawCover(ctx, outW, outH, img, { ...spec, blocks: [] }, fitMode);
    return { canvas, ctx, outW, outH };
  };
  const handleImportModels = async () => {
    if (importingModel || inpaintBusy) return;
    try {
      const selected = await openDialog({
        multiple: true,
        directory: false,
        filters: [
          { name: "去字模型（ONNX / ZIP）", extensions: ["onnx", "zip"] },
        ],
      });
      const paths = Array.isArray(selected)
        ? selected
        : typeof selected === "string"
          ? [selected]
          : [];
      if (!paths.length) return;
      setImportingModel(true);
      setInpaintMessage("正在导入模型…");
      const imported = await invokeCommand("submission_import_inpaint_models", {
        paths,
      });
      const engines = await invokeCommand("submission_inpaint_engines");
      const list = Array.isArray(engines) ? engines : [];
      setInpaintEngines(list);
      setInpaintEngine((prev) =>
        list.some((item) => item.id === prev && item.available)
          ? prev
          : list.find((item) => item.available)?.id || "",
      );
      setInpaintMessage(
        `已导入模型：${(imported || []).join("、")}，可直接选择使用`,
      );
    } catch (error) {
      setInpaintMessage(error?.message || "导入模型失败");
    } finally {
      setImportingModel(false);
    }
  };

  const handleInpaint = async () => {
    if (inpaintBusy || !img) return;
    if (!textBoxes.length) {
      setInpaintMessage("请先在左侧画面上拖动框选要移除的文字区域");
      return;
    }
    if (!inpaintEngine) {
      setInpaintMessage("未检测到可用的去字模型，请先安装模型");
      return;
    }
    setInpaintBusy(true);
    setInpaintMessage("正在修复，请稍候…");
    try {
      const base = renderBaseCanvasForInpaint();
      if (!base) throw new Error("当前没有可修复的封面底图");
      const imageData = base.ctx.getImageData(0, 0, base.outW, base.outH);
      const rgbaBase64 = bytesToBase64(new Uint8Array(imageData.data.buffer));
      const resultBase64 = await invokeCommand("submission_inpaint_image", {
        request: {
          width: base.outW,
          height: base.outH,
          rgbaBase64,
          boxes: textBoxes,
          engine: inpaintEngine,
        },
      });
      const outBytes = base64ToBytes(resultBase64);
      if (outBytes.length !== base.outW * base.outH * 4) {
        throw new Error("修复结果尺寸不匹配");
      }
      const outCanvas = document.createElement("canvas");
      outCanvas.width = base.outW;
      outCanvas.height = base.outH;
      const outCtx = outCanvas.getContext("2d");
      outCtx.putImageData(
        new ImageData(new Uint8ClampedArray(outBytes), base.outW, base.outH),
        0,
        0,
      );
      const dataUrl = outCanvas.toDataURL("image/jpeg", 0.92);
      const loaded = await loadImage(dataUrl);
      setImg(loaded);
      setUsingCustomImage(true);
      setFitMode("cover");
      setFrameInfo(null);
      setTextBoxes([]);
      setTextBoxDraft(null);
      setInpaintMessage("修复完成，可继续框选其他文字或直接确认封面");
    } catch (error) {
      setInpaintMessage(error?.message || "文字修复失败");
    } finally {
      setInpaintBusy(false);
    }
  };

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

  // 画布比例：统一按目标封面比例（16:9 / 4:3）展示与导出，自定义底图也会居中裁切到该比例
  const canvasRatio = aspectRatio;

  const handleConfirm = async () => {
    if (!img || uploading || extracting || livePreviewLoading || inpaintBusy) return;
    await ensureCoverFonts();
    let outW = 1920;
    if (usingCustomImage && img.naturalWidth > 0 && img.naturalHeight > 0) {
      outW = Math.max(960, Math.min(1920, img.naturalWidth));
    }
    const outH = Math.round(outW / aspectRatio);
    const canvas = document.createElement("canvas");
    canvas.width = outW;
    canvas.height = outH;
    drawCover(canvas.getContext("2d"), outW, outH, img, spec, fitMode);
    const dataUrl = canvas.toDataURL("image/jpeg", 0.92);
    await onConfirm?.({ dataUrl, width: outW, height: outH });
  };

  const modal = (
    <div className="fixed inset-0 z-[120] flex items-center justify-center bg-black/50 p-4 backdrop-blur-xs">
      <div className="flex max-h-[92vh] w-full max-w-[1120px] flex-col overflow-hidden rounded-2xl bg-white shadow-2xl ring-1 ring-black/10">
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
              {textRemoveMode ? (
                <div
                  className="absolute inset-0 z-20 cursor-crosshair touch-none"
                  onPointerDown={handleBoxPointerDown}
                  onPointerMove={handleBoxPointerMove}
                  onPointerUp={handleBoxPointerUp}
                  onPointerCancel={handleBoxPointerUp}
                >
                  {textBoxes.map((box, index) => (
                    <div
                      key={index}
                      className="pointer-events-none absolute border-2 border-rose-400 bg-rose-500/20"
                      style={{
                        left: `${box.x * 100}%`,
                        top: `${box.y * 100}%`,
                        width: `${box.width * 100}%`,
                        height: `${box.height * 100}%`,
                      }}
                    >
                      <span className="absolute -left-0.5 -top-5 rounded bg-rose-500 px-1 text-[10px] text-white">
                        框 {index + 1}
                      </span>
                    </div>
                  ))}
                  {textBoxDraft ? (
                    <div
                      className="pointer-events-none absolute border-2 border-dashed border-rose-300 bg-rose-400/15"
                      style={{
                        left: `${Math.min(textBoxDraft.x1, textBoxDraft.x2) * 100}%`,
                        top: `${Math.min(textBoxDraft.y1, textBoxDraft.y2) * 100}%`,
                        width: `${Math.abs(textBoxDraft.x2 - textBoxDraft.x1) * 100}%`,
                        height: `${Math.abs(textBoxDraft.y2 - textBoxDraft.y1) * 100}%`,
                      }}
                    />
                  ) : null}
                </div>
              ) : null}
            </div>

            {errorMsg ? (
              <div className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-xs text-amber-800">
                {errorMsg}
              </div>
            ) : null}
          </div>

          {/* 右侧：与 CoverEditor 一致的文字排版与样式编辑面板 */}
          <div className="space-y-3">
            <div className="flex items-center justify-between gap-2 rounded-lg bg-black/[0.03] px-3 py-2 text-xs">
              <span className="text-[var(--muted)]">画面适配</span>
              <select
                className="h-8 rounded-md border border-black/10 bg-white px-2 text-xs text-[var(--ink)]"
                value={fitMode}
                onChange={(e) => setFitMode(e.target.value)}
              >
                <option value="cover">铺满裁切</option>
                <option value="contain">完整显示（加黑边）</option>
              </select>
            </div>
            <div className="space-y-2 rounded-lg bg-black/[0.03] px-3 py-2 text-xs">
              <div className="flex items-center justify-between gap-2">
                <span className="font-semibold text-[var(--ink)]">去除画面文字</span>
                <button
                  type="button"
                  className={`h-8 rounded-md px-2.5 text-xs font-semibold disabled:opacity-50 ${
                    textRemoveMode
                      ? "bg-[#1F5BD8] text-white"
                      : "border border-black/10 bg-white text-[var(--ink)]"
                  }`}
                  disabled={inpaintBusy || !img}
                  onClick={() => {
                    setTextRemoveMode((prev) => !prev);
                    setTextBoxDraft(null);
                    setInpaintMessage("");
                  }}
                >
                  {textRemoveMode ? "退出框选" : "手动框选文字"}
                </button>
              </div>
              <div className="text-[11px] leading-relaxed text-[var(--muted)]">
                {textRemoveMode
                  ? "在左侧画面上拖动框选要移除的文字，可画多个框；再选择修复引擎开始修复。"
                  : "用于去除源视频自带的字幕、艺术字或水印，需手动框选文字区域。"}
              </div>
              {textRemoveMode ? (
                <>
                  <div className="flex items-center gap-2">
                    <span className="flex-none text-[var(--muted)]">修复引擎</span>
                    <select
                      className="h-8 min-w-0 flex-1 rounded-md border border-black/10 bg-white px-2 text-xs text-[var(--ink)]"
                      value={inpaintEngine}
                      disabled={inpaintBusy || importingModel || !inpaintEngines.length}
                      onChange={(e) => setInpaintEngine(e.target.value)}
                    >
                      {!inpaintEngines.length ? (
                        <option value="">未安装去字模型</option>
                      ) : null}
                      {inpaintEngines.map((engine) => (
                        <option
                          key={engine.id}
                          value={engine.id}
                          disabled={!engine.available}
                        >
                          {engine.label}
                          {engine.available ? "" : "（未安装）"}
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      className={btnCls}
                      disabled={importingModel || inpaintBusy}
                      onClick={handleImportModels}
                    >
                      {importingModel ? "导入中…" : "导入模型"}
                    </button>
                  </div>
                  {!inpaintEngines.some((item) => item.available) ? (
                    <div className="text-[11px] text-amber-700">
                      未检测到去字模型，可下载 .onnx / zip 后点击「导入模型」。
                    </div>
                  ) : null}
                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      className={btnCls}
                      disabled={!textBoxes.length || inpaintBusy}
                      onClick={() => setTextBoxes((boxes) => boxes.slice(0, -1))}
                    >
                      撤销上一个框
                    </button>
                    <button
                      type="button"
                      className={btnCls}
                      disabled={!textBoxes.length || inpaintBusy}
                      onClick={() => setTextBoxes([])}
                    >
                      清空框选
                    </button>
                    <button
                      type="button"
                      className="h-8 rounded-md bg-[#1F5BD8] px-3 text-xs font-semibold text-white hover:bg-[#1F4FB8] disabled:opacity-50"
                      disabled={!textBoxes.length || inpaintBusy || !img || !inpaintEngine}
                      onClick={handleInpaint}
                    >
                      {inpaintBusy ? "修复中…" : `开始修复（${textBoxes.length}）`}
                    </button>
                  </div>
                </>
              ) : null}
              {inpaintMessage ? (
                <div className="rounded-md border border-amber-200 bg-amber-50 px-2 py-1 text-[11px] text-amber-800">
                  {inpaintMessage}
                </div>
              ) : null}
            </div>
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

        {/* 帧位置进度条：全宽显示，长视频也能精确定位 */}
        {!usingCustomImage && frameInfo?.duration ? (
          <div className="mx-5 mb-3 flex items-center gap-3 rounded-lg bg-black/[0.03] px-3 py-2 text-xs text-[var(--muted)]">
            <span className="flex-none">帧位置</span>
            <span className="flex-none font-mono text-[var(--ink)]">{hms(seekSec)}</span>
            <input
              type="range"
              aria-label="帧位置"
              min={0}
              max={Math.max(1, Math.floor(frameInfo.duration))}
              step={0.5}
              value={Math.min(frameInfo.duration, seekSec)}
              disabled={extracting}
              onChange={handleSeekChange}
              onMouseUp={handleSeekCommit}
              onTouchEnd={handleSeekCommit}
              onKeyUp={handleSeekCommit}
              className="min-w-0 flex-1 accent-[#1F5BD8]"
            />
            <span className="flex-none font-mono">{hms(frameInfo.duration)}</span>
            {livePreviewLoading ? (
              <span className="flex-none text-[10px] text-[var(--muted)]">更新中…</span>
            ) : null}
          </div>
        ) : null}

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
            disabled={!img || extracting || uploading || livePreviewLoading || inpaintBusy}
            onClick={handleConfirm}
          >
            {uploading
              ? "正在上传封面…"
              : livePreviewLoading
                ? "正在更新画面…"
                : inpaintBusy
                  ? "正在修复文字…"
                  : "确认并使用此封面"}
          </button>
        </div>
      </div>
    </div>
  );

  return createPortal(modal, document.body);
}
