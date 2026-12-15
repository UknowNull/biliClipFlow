import { useEffect, useMemo, useRef, useState } from "react";
import { confirm as dialogConfirm } from "@tauri-apps/plugin-dialog";
import { invokeCommand } from "../../lib/tauri";
import { findTask } from "./RecordManageView";
import ReactionTimeline from "./ReactionTimeline";
import ReactionPlayer from "./ReactionPlayer";
import { btn } from "./reactionButtons";
import SubmissionSection from "../SubmissionSection";
import { buildMergeGroupId, emptySource } from "../submission/helpers";

// Reaction 评阅：一场直播里识别出的观看区间（按集），可预览、调整起止、改作品名与集数、拆分合并，
// 勾选后直接新建投稿或追加到已有投稿（视频更新），从录播源文件按起止剪辑，不渲染字幕。

const CATEGORIES = [
  ["anime", "番剧/动画"],
  ["movie", "电影"],
  ["tv", "电视剧"],
  ["show", "综艺/晚会"],
  ["video", "其他视频"],
];
const STAGE_LABELS = { QUEUED: "排队中", PREPARE: "准备", VISUAL: "画面分析", ASR: "语音识别", SPEAKER: "声纹判定", AI: "AI 识别" };
const COLORS = ["#1F5BD8", "#E8833A", "#1F7A45", "#9A4AD8", "#C2410C", "#0E7490"];

const pad = (n) => String(n).padStart(2, "0");
export const hms = (secs) => {
  const s = Math.max(0, Math.round(secs || 0));
  return `${pad(Math.floor(s / 3600))}:${pad(Math.floor((s % 3600) / 60))}:${pad(s % 60)}`;
};
const parseHms = (text) => {
  const raw = String(text || "").trim();
  if (!raw) return null;
  const parts = raw.split(":").map(Number);
  if (parts.length > 3 || parts.some((p) => !Number.isFinite(p) || p < 0)) return null;
  return parts.reduce((acc, p) => acc * 60 + p, 0);
};

// 新投稿标题：沿用模板标题《》前的部分（如「【奶绿的观影时间】跟奶绿一起看」），换成本次作品与季、集
export function buildReactionTitle(templateTitle, items) {
  const first = items[0] || {};
  const work = first.workTitle || "未知作品";
  const idx = (templateTitle || "").indexOf("《");
  const prefix = idx > 0 ? templateTitle.slice(0, idx) : "";
  let title = `${prefix}《${work}》`;
  if (first.season) title += `（${first.season}）`;
  const eps = items.map((i) => i.episode).filter(Boolean);
  if (eps.length === 1) title += `（${eps[0]}）`;
  else if (eps.length > 1) {
    const nums = eps.map((e) => (e.match(/\d+/) || [])[0]).filter(Boolean);
    title += nums.length === eps.length ? `（${nums[0]}~${nums[nums.length - 1]}）` : `（${eps[0]}~${eps[eps.length - 1]}）`;
  }
  return title.slice(0, 80);
}

// 网盘同步目录：模板目录里出现模板作品名时替换成本次作品，否则取模板目录的上一级拼作品名
export function buildBaiduPath(templatePath, templateTitle, work) {
  if (!templatePath) return "";
  const m = (templateTitle || "").match(/《([^》]+)》/);
  const oldWork = m ? m[1] : "";
  if (oldWork && templatePath.includes(`/${oldWork}`)) {
    const head = templatePath.slice(0, templatePath.indexOf(`/${oldWork}`));
    return `${head}/${work}`;
  }
  const parent = templatePath.replace(/\/[^/]*$/, "") || "/";
  return `${parent.replace(/\/$/, "")}/${work}`;
}

const partTitle = (item) => [item.season, item.episode].filter(Boolean).join(" ") || item.workTitle || "正片";

export default function ReactionReviewView({ anchor, session, onBack }) {
  const recordIds = session.recordIds;
  const [task, setTask] = useState(session.reaction || null);
  const [items, setItems] = useState([]);
  const [selected, setSelected] = useState(new Set());
  const [message, setMessage] = useState("");
  const [t, setT] = useState(0);
  const [submitItems, setSubmitItems] = useState(null); // 要投稿的区间；null 表示投稿层未打开
  const openSubmit = async (list) => {
    const done = list.filter((i) => i.status === "SUBMITTED");
    if (done.length && !(await dialogConfirm(`其中 ${done.length} 个区间已经投稿过，确定再次投稿吗？`, { title: "重复投稿", kind: "warning" }))) return;
    setSubmitItems(list);
  };
  const [selectedId, setSelectedId] = useState(null);
  const playerRef = useRef(null);

  const sessionSecs = useMemo(() => {
    const starts = session.records.map((r) => new Date(r.startTime).getTime());
    const ends = session.records.map((r) => new Date(r.endTime || r.startTime).getTime());
    return Math.max(60, (Math.max(...ends) - Math.min(...starts)) / 1000);
  }, [session.records]);

  const loadTask = async () => {
    const list = await invokeCommand("reaction_sessions", { roomId: anchor.uid });
    // 与录播列表的按钮用同一套匹配（精确匹配优先，否则取有交集的任务）
    const found = findTask(list || [], recordIds);
    setTask(found);
    return found;
  };
  const loadItems = async (taskId) => {
    if (!taskId) return;
    setItems((await invokeCommand("reaction_items", { taskId })) || []);
  };
  // 进入评阅页（或识别完成后首次有结果）时，默认选中第一个区间并定位到它的开头
  const autoSelected = useRef(false);
  useEffect(() => {
    if (autoSelected.current || !items.length) return;
    autoSelected.current = true;
    const first = items.find((i) => i.status !== "DROP") || items[0];
    setSelectedId(first.id);
    playerRef.current?.seek(first.startOffset, false);
  }, [items]);

  useEffect(() => {
    loadTask()
      .then((found) => loadItems(found?.taskId))
      .catch((err) => setMessage(err?.message || "读取 Reaction 结果失败"));
  }, [anchor.uid, session.key]);

  const running = task && ["QUEUED", "RUNNING"].includes(task.status);
  useEffect(() => {
    if (!running) return undefined;
    const timer = setInterval(async () => {
      try {
        const found = await loadTask();
        if (found && !["QUEUED", "RUNNING"].includes(found.status)) await loadItems(found.taskId);
      } catch {
        // 下次轮询再试
      }
    }, 2000);
    return () => clearInterval(timer);
  }, [running]);

  const analyze = async () => {
    const text = items.length
      ? "重新识别会生成一份新的观看区间，当前的评阅修改不会带过去（已投稿的投稿任务不受影响）。确定吗？"
      : "开始识别这场直播里观看视频内容的区间？会解码整场画面并做语音识别，可能持续数十分钟。";
    if (!(await dialogConfirm(text, { title: "Reaction 识别", kind: items.length ? "warning" : "info" }))) return;
    try {
      await invokeCommand("reaction_analyze", { roomId: anchor.uid, recordIds });
      setItems([]);
      setSelected(new Set());
      autoSelected.current = false;
      await loadTask();
    } catch (err) {
      setMessage(err?.message || "创建识别任务失败");
    }
  };

  const seek = (time, play = true) => playerRef.current?.seek(time, play);

  const replaceItem = (next) => setItems((prev) => prev.map((i) => (i.id === next.id ? next : i)).sort((a, b) => a.startOffset - b.startOffset));
  const itemsRef = useRef(items);
  itemsRef.current = items;
  const save = async (item, patch) => {
    // 以最新状态为底合并：连续修改两个字段时，后一次不会把前一次的改动写回旧值
    const latest = itemsRef.current.find((i) => i.id === item.id) || item;
    const merged = { ...latest, ...patch };
    if (patch.status === "DROP") {
      setSelected((prev) => {
        const next = new Set(prev);
        next.delete(item.id);
        return next;
      });
    }
    try {
      const saved = await invokeCommand("reaction_item_save", {
        item: {
          id: merged.id,
          startOffset: merged.startOffset,
          endOffset: merged.endOffset,
          category: merged.category,
          workTitle: merged.workTitle,
          season: merged.season,
          episode: merged.episode,
          status: merged.status,
        },
      });
      replaceItem(saved);
      return true;
    } catch (err) {
      setMessage(err?.message || "保存失败");
      return false;
    }
  };
  const setTime = (item, field, text) => {
    const secs = parseHms(text);
    if (secs == null) {
      setMessage("时间格式应为 时:分:秒");
      return;
    }
    save(item, { [field]: secs });
  };
  const split = async (item) => {
    if (!(t > item.startOffset + 1 && t < item.endOffset - 1)) {
      setMessage("先在播放器里定位到这一段中间的拆分点（当前播放位置）");
      return;
    }
    try {
      await invokeCommand("reaction_item_split", { id: item.id, at: t });
      await loadItems(task.taskId);
    } catch (err) {
      setMessage(err?.message || "拆分失败");
    }
  };
  const merge = async () => {
    try {
      await invokeCommand("reaction_item_merge", { ids: [...selected] });
      setSelected(new Set());
      await loadItems(task.taskId);
    } catch (err) {
      setMessage(err?.message || "合并失败");
    }
  };
  const remove = async (item) => {
    if (!(await dialogConfirm(`删除区间 ${hms(item.startOffset)}~${hms(item.endOffset)}？`, { title: "删除区间", kind: "warning" }))) return;
    try {
      await invokeCommand("reaction_item_delete", { id: item.id });
      setItems((prev) => prev.filter((i) => i.id !== item.id));
      setSelected((prev) => {
        const next = new Set(prev);
        next.delete(item.id);
        return next;
      });
    } catch (err) {
      setMessage(err?.message || "删除失败");
    }
  };
  // 时间轴拖动边界后保存（相邻两集一起改），并把画面停在新边界上方便核对
  const commitBounds = async (changes, edgeAt) => {
    const before = itemsRef.current;
    // 先在界面上落到新位置，避免松手后色块弹回旧位置
    setItems((prev) => prev.map((i) => {
      const c = changes.find((x) => x.id === i.id);
      return c ? { ...i, startOffset: c.startOffset, endOffset: c.endOffset } : i;
    }));
    for (const c of changes) {
      const item = before.find((i) => i.id === c.id);
      // 任一保存失败就停下并按数据库重新读取，界面与实际保存结果保持一致（失败提示里可再手动调整）
      if (item && !(await save(item, { startOffset: c.startOffset, endOffset: c.endOffset }))) {
        await loadItems(task.taskId);
        return;
      }
    }
    seek(edgeAt, false);
  };
  // 把选中区间的起点或终点设到当前播放位置（紧挨着的上一集/下一集同步移动分界）
  const setEdgeToPlayhead = (item, edge) => {
    const sorted = [...items].sort((a, b) => a.startOffset - b.startOffset);
    const idx = sorted.findIndex((i) => i.id === item.id);
    const prev = sorted[idx - 1];
    const next = sorted[idx + 1];
    if (edge === "start") {
      if (!(t < item.endOffset - 10)) return setMessage("播放位置要在这一段终点之前");
      const changes = [{ id: item.id, startOffset: t, endOffset: item.endOffset }];
      if (prev && prev.status !== "SUBMITTED" && item.startOffset - prev.endOffset <= 1.5) {
        if (!(t > prev.startOffset + 10)) return setMessage("播放位置越过了上一段的起点");
        changes.push({ id: prev.id, startOffset: prev.startOffset, endOffset: t });
      } else if (prev && t < prev.endOffset) return setMessage("播放位置和上一段重叠了");
      return commitBounds(changes, t);
    }
    if (!(t > item.startOffset + 10)) return setMessage("播放位置要在这一段起点之后");
    const changes = [{ id: item.id, startOffset: item.startOffset, endOffset: t }];
    if (next && next.status !== "SUBMITTED" && next.startOffset - item.endOffset <= 1.5) {
      if (!(t < next.endOffset - 10)) return setMessage("播放位置越过了下一段的终点");
      changes.push({ id: next.id, startOffset: t, endOffset: next.endOffset });
    } else if (next && t > next.startOffset) return setMessage("播放位置和下一段重叠了");
    return commitBounds(changes, t);
  };

  const addAtPlayhead = async () => {
    try {
      const created = await invokeCommand("reaction_item_create", { taskId: task.taskId, startOffset: t, endOffset: Math.min(sessionSecs, t + 1440) });
      setItems((prev) => [...prev, created].sort((a, b) => a.startOffset - b.startOffset));
    } catch (err) {
      setMessage(err?.message || "新增失败");
    }
  };

  const toggle = (id) =>
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  // 多选：⌘/Ctrl 点击切换单个，Shift 点击选中上次点击到这次之间的全部区间（跳过标为不要的）
  const lastPicked = useRef(null);
  const pick = (id, e) => {
    const selectable = (i) => i.status !== "DROP";
    if (e?.shiftKey && lastPicked.current != null) {
      const ids = items.map((i) => i.id);
      const [a, b] = [ids.indexOf(lastPicked.current), ids.indexOf(id)].sort((x, y) => x - y);
      if (a >= 0 && b >= 0) {
        setSelected((prev) => new Set([...prev, ...items.slice(a, b + 1).filter(selectable).map((i) => i.id)]));
        setSelectedId(id);
        return;
      }
    }
    lastPicked.current = id;
    if (e?.metaKey || e?.ctrlKey || e?.target?.type === "checkbox") {
      if (items.find((i) => i.id === id && selectable(i))) toggle(id);
    }
    setSelectedId(id);
  };
  const selectableIds = items.filter((i) => i.status !== "DROP").map((i) => i.id);
  const allSelected = selectableIds.length > 0 && selectableIds.every((id) => selected.has(id));
  const selectedItems = items.filter((i) => selected.has(i.id));
  const workColor = useMemo(() => {
    const map = {};
    items.forEach((i) => {
      if (!(i.workTitle in map)) map[i.workTitle] = COLORS[Object.keys(map).length % COLORS.length];
    });
    return map;
  }, [items]);

  const statusChip = (item) =>
    item.status === "SUBMITTED"
      ? ["已投稿", "bg-[#E8F5EE] text-[#1F7A45]"]
      : item.status === "DROP"
        ? ["不要", "bg-black/5 text-[var(--muted)]"]
        : ["待投稿", "bg-[#FFF3E6] text-[#9A4A0C]"];

  return (
    <div className="space-y-4">
      <section className="flex flex-wrap items-center gap-4 rounded-2xl bg-[var(--surface)]/90 p-5 shadow-sm ring-1 ring-black/5">
        <button className={btn("edit", "lg")} onClick={onBack}>
          ‹ 录播记录
        </button>
        <div className="min-w-0 flex-1">
          <p className="text-xs uppercase tracking-[0.2em] text-[var(--muted)]">Reaction 评阅</p>
          <h2 className="truncate text-xl font-semibold text-[var(--ink)]">
            {session.day} {session.title}
          </h2>
          <p className="mt-0.5 text-xs text-[var(--muted)]">
            {!task
              ? "尚未识别"
              : running
                ? `${STAGE_LABELS[task.stage] || "识别中"} ${Math.round(task.progress || 0)}%`
                : task.status === "FAILED"
                  ? `识别失败：${task.errorMessage || "未知原因"}`
                  : `识别出 ${items.length} 个观看区间${task.errorMessage ? ` · ${task.errorMessage}` : ""}`}
          </p>
        </div>
        <button
          className={btn("run", "lg")}
          disabled={running}
          onClick={analyze}
        >
          {task ? "重新识别" : "开始识别"}
        </button>
      </section>

      {message ? (
        <div className="flex items-center justify-between rounded-xl bg-[#FDECEC] px-4 py-2 text-sm text-[#B42318]">
          <span>{message}</span>
          <button className={btn("link")} onClick={() => setMessage("")}>
            关闭
          </button>
        </div>
      ) : null}

      <section className="space-y-3 rounded-2xl bg-[var(--surface)]/90 p-5 shadow-sm ring-1 ring-black/5">
        <ReactionPlayer ref={playerRef} roomId={anchor.uid} recordIds={recordIds} sessionSecs={sessionSecs} t={t} onTime={setT} />
        <div className="flex items-center gap-3 text-xs text-[var(--muted)]">
          <span className="tabular-nums">当前 {hms(t)}</span>
          <span>拖动进度条或点时间轴跳转；拆分以当前播放位置为拆分点</span>
          {task && !running ? (
            <button className={`ml-auto ${btn("edit")}`} onClick={addAtPlayhead}>
              从当前位置新增区间
            </button>
          ) : null}
        </div>
        <ReactionTimeline
          items={items}
          sessionSecs={sessionSecs}
          t={t}
          selectedId={selectedId}
          colorOf={(i) => workColor[i.workTitle]}
          labelOf={(i) => [i.workTitle || "未命名", i.season, i.episode].filter(Boolean).join(" ")}
          onSeek={(sec) => seek(sec, false)}
          onSelect={pick}
          checkedIds={selected}
          onCommit={commitBounds}
        />
        {(() => {
          const item = items.find((i) => i.id === selectedId);
          if (!item) return <div className="text-xs text-[var(--muted)]">点时间轴上的色块选中一段，可以精确调整起止、拆分</div>;
          const locked = item.status === "SUBMITTED";
          return (
            <div className="flex flex-wrap items-center gap-2 rounded-lg bg-black/[0.03] px-3 py-2 text-xs">
              <span className="h-3 w-3 rounded-sm" style={{ background: workColor[item.workTitle] }} />
              <span className="font-semibold text-[var(--ink)]">{[item.workTitle || "未命名", item.season, item.episode].filter(Boolean).join(" ")}</span>
              <span className="flex items-center gap-1 tabular-nums">
                <TimeInput value={item.startOffset} onCommit={(v) => setTime(item, "startOffset", v)} />~
                <TimeInput value={item.endOffset} onCommit={(v) => setTime(item, "endOffset", v)} />
              </span>
              <button className={btn("preview")} onClick={() => seek(item.startOffset)}>看开头</button>
              <button className={btn("preview")} onClick={() => seek(Math.max(item.startOffset, item.endOffset - 60))}>看结尾</button>
              <button className={btn("edit")} disabled={locked} onClick={() => setEdgeToPlayhead(item, "start")}>起点设为播放位置</button>
              <button className={btn("edit")} disabled={locked} onClick={() => setEdgeToPlayhead(item, "end")}>终点设为播放位置</button>
              <button className={btn("edit")} disabled={locked} onClick={() => split(item)}>在播放位置拆分</button>
              {locked ? <span className="text-[var(--muted)]">已投稿，不能调整</span> : null}
            </div>
          );
        })()}
      </section>

      <section className="rounded-2xl bg-[var(--surface)]/90 shadow-sm ring-1 ring-black/5">
        <div className="flex flex-wrap items-center gap-2 border-b border-black/5 px-5 py-3">
          <label className="flex items-center gap-1.5 text-sm font-semibold text-[var(--ink)]">
            <input type="checkbox" checked={allSelected} disabled={!selectableIds.length} onChange={() => setSelected(allSelected ? new Set() : new Set(selectableIds))} />
            观看区间
          </label>
          <span className="text-xs text-[var(--muted)]">已选 {selected.size} 个 · 时间轴或列表中 ⌘/Ctrl 点击多选，Shift 点击连选</span>
          <button
            className={`ml-auto ${btn("edit", "md")}`}
            disabled={selected.size < 2}
            onClick={merge}
          >
            合并为一个区间
          </button>
          <button
            className={btn("primary", "md")}
            disabled={!selectedItems.length || selectedItems.some((i) => i.status === "DROP")}
            onClick={() => openSubmit(selectedItems)}
          >
            投稿所选（{selected.size}）
          </button>
        </div>
        {items.length === 0 ? (
          <div className="px-5 py-8 text-center text-sm text-[var(--muted)]">{running ? "识别中…" : "暂无观看区间"}</div>
        ) : (
          items.map((item) => {
            const [chipText, chipClass] = statusChip(item);
            return (
              <div
                key={item.id}
                className={`grid grid-cols-[24px_200px_minmax(160px,1fr)_110px_110px_120px_auto] items-center gap-2 border-b border-black/5 px-5 py-2.5 text-sm ${item.id === selectedId ? "bg-[#EEF3FF]" : ""}`}
                // Shift 连选时不让浏览器顺带选中行内文字（输入框内照常）
                onMouseDown={(e) => e.shiftKey && !e.target.closest("input,select") && e.preventDefault()}
                onClick={(e) => {
                  // 行内输入框、按钮上的点击不改变选择
                  if (e.target.closest("input:not([type=checkbox]),select,button")) return;
                  pick(item.id, e);
                }}
              >
                <input type="checkbox" checked={selected.has(item.id)} onChange={() => {}} disabled={item.status === "DROP"} />
                <span className="flex items-center gap-1 tabular-nums">
                  <TimeInput value={item.startOffset} onCommit={(v) => setTime(item, "startOffset", v)} />
                  <span>~</span>
                  <TimeInput value={item.endOffset} onCommit={(v) => setTime(item, "endOffset", v)} />
                </span>
                <span className="flex min-w-0 items-center gap-1.5">
                  <span className="h-3 w-3 shrink-0 rounded-sm" style={{ background: workColor[item.workTitle] }} />
                  <TextInput value={item.workTitle} placeholder="作品名" onCommit={(v) => save(item, { workTitle: v })} className="min-w-0 flex-1" />
                </span>
                <TextInput value={item.season} placeholder="季（可空）" onCommit={(v) => save(item, { season: v })} />
                <TextInput value={item.episode} placeholder="集（可空）" onCommit={(v) => save(item, { episode: v })} />
                <select
                  className="h-8 rounded-md border border-black/10 bg-white px-1 text-xs"
                  value={item.category || "video"}
                  onChange={(e) => save(item, { category: e.target.value })}
                >
                  {CATEGORIES.map(([v, label]) => (
                    <option key={v} value={v}>
                      {label}
                    </option>
                  ))}
                </select>
                <span className="flex flex-wrap items-center justify-end gap-1.5">
                  <span className={`rounded-md px-2 py-0.5 text-xs ${chipClass}`} title={item.reason}>
                    {chipText} · {Math.round((item.endOffset - item.startOffset) / 60)} 分钟
                  </span>
                  <button className={btn("preview")} onClick={() => seek(item.startOffset)}>
                    看开头
                  </button>
                  <button className={btn("preview")} onClick={() => seek(Math.max(item.startOffset, item.endOffset - 60))}>
                    看结尾
                  </button>
                  <button className={btn("edit")} onClick={() => split(item)}>
                    拆分
                  </button>
                  {item.status !== "SUBMITTED" ? (
                    <button
                      className={btn("warn")}
                      onClick={() => save(item, { status: item.status === "DROP" ? "PENDING" : "DROP" })}
                    >
                      {item.status === "DROP" ? "恢复" : "不要"}
                    </button>
                  ) : null}
                  <button className={btn("danger")} onClick={() => remove(item)}>
                    删除
                  </button>
                  <button className={btn("primary")} disabled={item.status === "DROP"} onClick={() => openSubmit([item])}>
                    投稿
                  </button>
                </span>
              </div>
            );
          })
        )}
      </section>

      {submitItems ? (
        <ReactionSubmitModal
          anchor={anchor}
          taskId={task.taskId}
          items={[...submitItems].sort((a, b) => a.startOffset - b.startOffset)}
          onClose={async (text) => {
            setSubmitItems(null);
            if (text) {
              setSelected(new Set());
              setMessage(text);
              await loadItems(task.taskId);
            }
          }}
        />
      ) : null}
    </div>
  );
}

function TimeInput({ value, onCommit }) {
  const [text, setText] = useState(hms(value));
  useEffect(() => setText(hms(value)), [value]);
  return (
    <input
      className="h-8 w-[84px] rounded-md border border-black/10 bg-white px-1.5 text-xs tabular-nums"
      value={text}
      onChange={(e) => setText(e.target.value)}
      onBlur={() => text !== hms(value) && onCommit(text)}
      onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
    />
  );
}

function TextInput({ value, placeholder, onCommit, className = "" }) {
  const [text, setText] = useState(value || "");
  useEffect(() => setText(value || ""), [value]);
  return (
    <input
      className={`h-8 rounded-md border border-black/10 bg-white px-2 text-xs ${className}`}
      value={text}
      placeholder={placeholder}
      onChange={(e) => setText(e.target.value)}
      onBlur={() => text.trim() !== (value || "") && onCommit(text.trim())}
      onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
    />
  );
}

// 投稿弹窗：新建投稿（沿用该主播最近一次观影投稿的分区、标签、合集、网盘设置）或追加到已有投稿；可选分段。
// 每个区间作为一个合并组：跨录播文件的区间先拼接成一段，不分段时一个区间就是一个分P。
// 投稿：每个区间默认单独投稿，按标签页展示；每页内嵌投稿页的「新增投稿任务 / 追加视频」表单，
// 区间预填为源视频，投稿信息按该主播最近一次观影投稿预填；提交成功后把区间标为已投稿。
// 也可以切换为把所选区间合成一个投稿（每个区间一个分P）
function ReactionSubmitModal({ anchor, taskId, items, onClose }) {
  const [ctx, setCtx] = useState(null);
  const [pieces, setPieces] = useState(null);
  const [uid, setUid] = useState("");
  const [error, setError] = useState("");
  const [combine, setCombine] = useState(false);
  const [active, setActive] = useState(0);
  const [visited, setVisited] = useState(() => new Set([0]));
  const [done, setDone] = useState({}); // 标签 key → 提交结果文案

  useEffect(() => {
    Promise.all([
      invokeCommand("reaction_submit_context", { roomId: anchor.uid }),
      invokeCommand("reaction_item_pieces", { taskId, itemIds: items.map((i) => i.id) }),
      invokeCommand("auth_status").catch(() => null),
    ])
      .then(([value, list, auth]) => {
        setUid(String(auth?.activeAccount?.userId || ""));
        setPieces(list || []);
        setCtx(value || {});
      })
      .catch((err) => setError(err?.message || "读取投稿信息失败"));
  }, []);

  const groups = combine ? [{ key: "all", items }] : items.map((i) => ({ key: String(i.id), items: [i] }));
  const doneCount = groups.filter((g) => done[g.key]).length;
  const open = (idx) => {
    setActive(idx);
    setVisited((prev) => new Set([...prev, idx]));
  };
  // 各标签页的提交回调在打开时就固定下来了，这里读最新状态，避免后提交的覆盖先提交的
  const latest = useRef({});
  latest.current = { done, groups };
  const close = () => {
    const texts = Object.values(latest.current.done);
    onClose(texts.length ? texts.join("；") : null);
  };
  const submitted = (key, text) => {
    const next = { ...latest.current.done, [key]: text };
    latest.current.done = next;
    setDone(next);
    const rest = latest.current.groups.findIndex((g) => !next[g.key]);
    if (rest < 0) onClose(Object.values(next).join("；"));
    else open(rest);
  };
  const tabLabel = (g) =>
    g.items.length > 1 ? `合并投稿（${g.items.length} 个区间）` : [g.items[0].workTitle || "未命名", g.items[0].season, g.items[0].episode].filter(Boolean).join(" ");

  return (
    <div className="fixed inset-0 z-50 overflow-y-auto bg-[#f2f4f7] p-6">
      <div className="mx-auto max-w-6xl space-y-6">
        {/* 顶部栏与标签页沿用投稿页的卡片、标题和胶囊按钮样式，和下方内嵌表单保持一致 */}
        <div className="rounded-2xl bg-[var(--surface)]/90 p-6 shadow-sm ring-1 ring-black/5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <p className="text-sm uppercase tracking-[0.2em] text-[var(--muted)]">Reaction 投稿</p>
              <h2 className="text-2xl font-semibold text-[var(--ink)]">投稿 {items.length} 个观看区间</h2>
            </div>
            <div className="flex flex-wrap items-center gap-3">
              {items.length > 1 ? (
                <label className="flex items-center gap-2 text-sm text-[var(--muted)]" title="默认每个区间单独投稿；勾选后合成一个投稿，每个区间一个分P">
                  <input
                    type="checkbox"
                    checked={combine}
                    disabled={doneCount > 0}
                    onChange={(e) => {
                      setCombine(e.target.checked);
                      setActive(0);
                      setVisited(new Set([0]));
                    }}
                  />
                  合成一个投稿
                </label>
              ) : null}
              <span className="text-xs text-[var(--muted)]">已提交 {doneCount}/{groups.length}</span>
              <button className="rounded-full border border-black/10 bg-white px-3 py-1 text-xs font-semibold text-[var(--ink)]" onClick={close}>
                {doneCount ? "完成" : "关闭"}
              </button>
            </div>
          </div>
          {groups.length > 1 ? (
            <div className="mt-4 flex flex-wrap gap-2">
              {groups.map((g, idx) => (
                <button
                  key={g.key}
                  className={`rounded-full border px-3 py-1 text-xs font-semibold transition ${
                    idx === active ? "border-[#1F5BD8] bg-[#EEF3FF] text-[#1F4FB8]" : "border-black/10 bg-white text-[var(--ink)] hover:border-black/30"
                  }`}
                  onClick={() => open(idx)}
                >
                  {done[g.key] ? "✓ " : ""}
                  {tabLabel(g)}
                </button>
              ))}
            </div>
          ) : null}
        </div>
        {error ? <div className="rounded-xl bg-[#FDECEC] px-4 py-2 text-sm text-[#B42318]">{error}</div> : null}
        {!ctx || !pieces ? (
          !error ? <div className="py-10 text-center text-sm text-[var(--muted)]">正在准备投稿信息…</div> : null
        ) : (
          groups.map((g, idx) =>
            visited.has(idx) ? (
              <div key={g.key} className={idx === active ? "" : "hidden"}>
                <ReactionSubmitTab
                  group={g.items}
                  ctx={ctx}
                  pieces={pieces}
                  uid={uid}
                  doneText={done[g.key]}
                  onCancel={close}
                  onSubmitted={(text) => submitted(g.key, text)}
                />
              </div>
            ) : null,
          )
        )}
      </div>
    </div>
  );
}

function ReactionSubmitTab({ group, ctx, pieces, uid, doneText, onCancel, onSubmitted }) {
  const work = group[0]?.workTitle || "";
  // 已有同作品的投稿时默认追加（视频更新），否则新建
  const match = (ctx.targets || []).find((x) => work && x.title.includes(`《${work}`));
  const [mode, setMode] = useState(match ? "update" : "new");
  const [targetId, setTargetId] = useState(match?.taskId || "");
  const target = (ctx.targets || []).find((x) => x.taskId === targetId);

  // 只随新建/追加与追加目标变化；其余输入在打开后不变，避免内嵌表单被重建、丢掉用户已改的内容
  const embed = useMemo(() => {
    if (mode === "update" && !target) return null;
    const tpl = ctx.template || {};
    const segmentation = tpl.enableSegmentation !== false;
    const groupPieces = group.map((item) => pieces.find((p) => p.itemId === item.id)?.pieces || []);
    const fill = (set) => {
      const sources = [];
      const mergeItems = [];
      groupPieces.forEach((list, idx) => {
        const ids = list.map((p) => {
          const src = { ...emptySource(sources.length), sourceFilePath: p.sourceFilePath, startTime: p.startTime, endTime: p.endTime };
          sources.push(src);
          return src.localId;
        });
        // 每个区间一个合并组（跨多个录播文件时自动拼接）；不分段时分P标题用集数
        mergeItems.push({ id: buildMergeGroupId(), type: "GROUP", sourceIds: ids, uploadPartTitle: segmentation ? "" : partTitle(group[idx]), uploadPartTitleMode: segmentation ? "AUTO" : "CUSTOM" });
      });
      set.setSources(sources);
      set.setMergeItems(mergeItems);
      set.setSegmentationEnabled(mode === "update" ? true : segmentation);
      if (tpl.segmentDurationSeconds) {
        set.setWorkflowConfig((prev) => ({ ...prev, segmentationConfig: { ...prev.segmentationConfig, segmentDurationSeconds: tpl.segmentDurationSeconds } }));
      }
      if (mode === "new") {
        set.setTaskForm((prev) => ({
          ...prev,
          title: buildReactionTitle(tpl.title || "", group),
          description: tpl.description || prev.description,
          partitionId: tpl.partitionId ? String(tpl.partitionId) : prev.partitionId,
          collectionId: tpl.collectionId ? String(tpl.collectionId) : prev.collectionId,
          collectionSectionId: tpl.collectionSectionId ? String(tpl.collectionSectionId) : prev.collectionSectionId,
          activityTopicId: tpl.topicId ? String(tpl.topicId) : prev.activityTopicId,
          activityMissionId: tpl.missionId ? String(tpl.missionId) : prev.activityMissionId,
          activityTitle: tpl.activityTitle || prev.activityTitle,
          videoType: tpl.videoType || prev.videoType,
          segmentPrefix: tpl.segmentPrefix || prev.segmentPrefix,
          baiduSyncEnabled: Boolean(tpl.baiduSyncEnabled),
          baiduSyncPath: tpl.baiduSyncEnabled ? buildBaiduPath(tpl.baiduSyncPath, tpl.title, work) : "",
          baiduSyncFilename: tpl.baiduSyncEnabled ? `${work}.mp4` : "",
        }));
        set.setTags(String(tpl.tags || "").split(/[,，]/).map((t) => t.trim()).filter(Boolean));
      }
    };
    return {
      mode,
      target,
      fill,
      onCancel,
      // 投稿已创建；这里不再抛错，避免投稿页把它当成提交失败
      onDone: async (submissionTaskId) => {
        const head = mode === "update" ? `已追加到「${target?.title}」` : `已创建投稿「${work}」`;
        try {
          if (submissionTaskId) await invokeCommand("reaction_mark_submitted", { itemIds: group.map((i) => i.id), submissionTaskId });
          onSubmitted(head);
        } catch (err) {
          onSubmitted(`${head}，但标记区间为已投稿失败（${err?.message || err}），请勿重复投稿`);
        }
      },
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mode, targetId]);

  if (doneText) {
    return <div className="rounded-2xl bg-[var(--surface)]/90 p-6 py-10 text-center text-sm text-[#1F7A45] shadow-sm ring-1 ring-black/5">✓ {doneText}，可在投稿管理查看进度</div>;
  }
  return (
    <div className="space-y-6">
      <div className="rounded-2xl bg-[var(--surface)]/90 p-6 shadow-sm ring-1 ring-black/5">
        <div className="flex flex-wrap items-center gap-3">
          <span className="text-sm uppercase tracking-[0.2em] text-[var(--muted)]">投稿方式</span>
          {[
            ["new", "新建投稿"],
            ["update", "视频更新"],
          ].map(([v, label]) => (
            <button
              key={v}
              className={`rounded-full border px-3 py-1 text-xs font-semibold transition ${
                mode === v ? "border-[#1F5BD8] bg-[#EEF3FF] text-[#1F4FB8]" : "border-black/10 bg-white text-[var(--ink)] hover:border-black/30"
              }`}
              onClick={() => setMode(v)}
            >
              {label}
            </button>
          ))}
          <span className="text-xs text-[var(--muted)]">
            {group.length > 1 ? `${group.length} 个区间` : `${hms(group[0].startOffset)}~${hms(group[0].endOffset)}`}
          </span>
        </div>
        {mode === "update" ? (
          <div className="mt-3 space-y-1">
            <div className="text-xs text-[var(--muted)]">追加到（该主播录播投过的观影投稿）</div>
            <select
              className="w-full rounded-lg border border-black/10 bg-white/80 px-3 py-2 text-sm focus:border-[var(--accent)] focus:outline-none"
              value={targetId}
              onChange={(e) => setTargetId(e.target.value)}
            >
              <option value="">请选择要追加的投稿</option>
              {(ctx.targets || []).map((x) => (
                <option key={x.taskId} value={x.taskId}>
                  {x.title}（{x.bvid}）
                </option>
              ))}
            </select>
          </div>
        ) : null}
      </div>
      {embed ? (
        // 内嵌表单里的宽表格（如视频更新的源视频表 min-w-[1228px]）放在 grid 里会把卡片撑宽，这里限制 grid 子项不超出，表格在自身容器内横向滚动
        <div className="min-w-0 [&_.grid>*]:min-w-0">
          <SubmissionSection key={`${mode}-${targetId}`} activeBilibiliUid={uid} embed={embed} />
        </div>
      ) : (
        <div className="py-10 text-center text-sm text-[var(--muted)]">请选择要追加的投稿</div>
      )}
    </div>
  );
}
