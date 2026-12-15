import { useEffect, useRef, useState } from "react";
import {
  buildMergeGroupId,
  buildSourceVideoPayload,
  emptySource,
  formatSourceBindingSummary,
  insertMergeItemClone,
  insertSourceBelow,
  isDirectSourceInput,
  isDownloadUrlInput,
  resolveSourceRemoteInput,
  resolveUploadPartTitles,
} from "./helpers";
import { validateSourceVideos } from "../../lib/submissionEditDiff";
import { invokeCommand } from "../../lib/tauri";
import { open as openDialog } from "@tauri-apps/plugin-dialog";

export default function SubmissionUpdateView({
  embed,
  applySourceDownloadUrlBinding,
  applyUploadTitle,
  backToList,
  buildGroupedSourceIdSet,
  buildMergeGroupsPayload,
  clampTimeSeconds,
  currentPage,
  defaultBaiduSyncPath,
  formatDurationHms,
  handleChooseSourceRemotePart,
  handleOpenSyncPicker,
  isVideoFilePath,
  loadTasks,
  message,
  normalizeTimeValue,
  pageSize,
  parseHmsToSeconds,
  resetUpdateState,
  setMessage,
  setSourceRemotePickerIndex,
  setSourceRemotePickerOpen,
  setSourceRemotePickerTarget,
  setSubmissionView,
  setUpdateBaiduSync,
  setUpdateImportInput,
  setUpdateImportLoading,
  setUpdateImportOpen,
  setUpdateImportResults,
  setUpdateImportSelection,
  setUpdateMergeItems,
  setUpdateMergeSelection,
  setUpdateSegmentPrefix,
  setUpdateSegmentationEnabled,
  setUpdateSourceVideos,
  setUpdateSubmitting,
  setUpdateWorkflowConfig,
  sourcePartPickerLoadingId,
  statusFilter,
  submissionView,
  syncMergeItemsWithSources,
  updateBaiduSync,
  updateMergeItems,
  updateMergeSelection,
  updateSegmentPrefix,
  updateSegmentationEnabled,
  updateSourceVideos,
  updateSubmitting,
  updateTaskDir,
  updateTaskId,
  updateWorkflowConfig,
}) {
  const isUpdateView = submissionView === "update";
  const [draggingUpdateMergeItemId, setDraggingUpdateMergeItemId] = useState("");
  const [draggingUpdateMergeGroupSource, setDraggingUpdateMergeGroupSource] = useState({
    groupId: "",
    sourceId: "",
  });
  const updateMergeDragRef = useRef({ activeId: "", overId: "" });
  const updateMergeGroupDragRef = useRef({ groupId: "", activeId: "", overId: "" });

  const groupedSourceIds = buildGroupedSourceIdSet(updateMergeItems);
  const updateUploadTitleHints = resolveUploadPartTitles(updateMergeItems, updateSourceVideos);

  const openSourceRemotePicker = (index) => {
    setSourceRemotePickerTarget?.("update");
    setSourceRemotePickerIndex?.(index);
    setSourceRemotePickerOpen?.(true);
  };

  const updateUpdateMergeGroupTitle = (groupId, value) => {
    setUpdateMergeItems((prev) =>
      prev.map((item) =>
        item.type === "GROUP" && item.id === groupId
          ? applyUploadTitle(item, value)
          : item,
      ),
    );
  };

  const reorderUpdateMergeItems = (fromId, toId) => {
    if (!fromId || !toId || fromId === toId) return;
    setUpdateMergeItems((prev) => {
      const fromIdx = prev.findIndex((item) => item.id === fromId);
      const toIdx = prev.findIndex((item) => item.id === toId);
      if (fromIdx < 0 || toIdx < 0 || fromIdx === toIdx) return prev;
      const next = [...prev];
      const [moved] = next.splice(fromIdx, 1);
      next.splice(toIdx, 0, moved);
      return next;
    });
  };

  const reorderUpdateMergeGroupSources = (groupId, fromSourceId, toSourceId) => {
    if (!groupId || !fromSourceId || !toSourceId || fromSourceId === toSourceId) return;
    setUpdateMergeItems((prev) =>
      prev.map((item) => {
        if (item.type !== "GROUP" || item.id !== groupId) return item;
        const list = [...(item.sourceIds || [])];
        const fromIdx = list.indexOf(fromSourceId);
        const toIdx = list.indexOf(toSourceId);
        if (fromIdx < 0 || toIdx < 0 || fromIdx === toIdx) return item;
        const [moved] = list.splice(fromIdx, 1);
        list.splice(toIdx, 0, moved);
        return { ...item, sourceIds: list };
      }),
    );
  };

  useEffect(() => {
    if (!draggingUpdateMergeItemId && !draggingUpdateMergeGroupSource.sourceId) {
      return undefined;
    }
    const onMove = (event) => {
      const { clientX, clientY } = event;
      if (!Number.isFinite(clientX) || !Number.isFinite(clientY)) return;
      const target = document.elementFromPoint(clientX, clientY);
      if (!target || typeof target.closest !== "function") return;

      if (updateMergeDragRef.current.activeId) {
        const row = target.closest("[data-update-merge-item-id]");
        const overId = String(row?.dataset?.updateMergeItemId || "").trim();
        if (overId && overId !== updateMergeDragRef.current.overId) {
          updateMergeDragRef.current.overId = overId;
          reorderUpdateMergeItems(updateMergeDragRef.current.activeId, overId);
        }
      }
      if (updateMergeGroupDragRef.current.activeId) {
        const row = target.closest("[data-update-merge-source-id]");
        const overGroupId = String(row?.dataset?.updateMergeGroupId || "").trim();
        const overSourceId = String(row?.dataset?.updateMergeSourceId || "").trim();
        if (
          overGroupId === updateMergeGroupDragRef.current.groupId &&
          overSourceId &&
          overSourceId !== updateMergeGroupDragRef.current.overId
        ) {
          updateMergeGroupDragRef.current.overId = overSourceId;
          reorderUpdateMergeGroupSources(
            updateMergeGroupDragRef.current.groupId,
            updateMergeGroupDragRef.current.activeId,
            overSourceId,
          );
        }
      }
    };
    const onUp = () => {
      updateMergeDragRef.current = { activeId: "", overId: "" };
      updateMergeGroupDragRef.current = { groupId: "", activeId: "", overId: "" };
      setDraggingUpdateMergeItemId("");
      setDraggingUpdateMergeGroupSource({ groupId: "", sourceId: "" });
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
    };
  }, [draggingUpdateMergeItemId, draggingUpdateMergeGroupSource.sourceId]);

  const handleUpdateMergeItemPointerDown = (event, itemId) => {
    if (event.button !== 0) return;
    const normalizedId = String(itemId || "").trim();
    if (!normalizedId) return;
    event.preventDefault();
    event.stopPropagation();
    updateMergeDragRef.current = { activeId: normalizedId, overId: normalizedId };
    setDraggingUpdateMergeItemId(normalizedId);
  };

  const handleUpdateMergeGroupSourcePointerDown = (event, groupId, sourceId) => {
    if (event.button !== 0) return;
    const gId = String(groupId || "").trim();
    const sId = String(sourceId || "").trim();
    if (!gId || !sId) return;
    event.preventDefault();
    event.stopPropagation();
    updateMergeGroupDragRef.current = { groupId: gId, activeId: sId, overId: sId };
    setDraggingUpdateMergeGroupSource({ groupId: gId, sourceId: sId });
  };

  const resolveUpdateSourceIndexById = (sourceId) =>
    updateSourceVideos.findIndex((item) => item.localId === sourceId);

  // 主表与合并组内层子表共用同一套固定列宽，保证每一列严格垂直对齐
  const renderTableColGroup = () => (
    <colgroup>
      <col className="w-[62px]" />
      <col className="w-[46px]" />
      <col className="w-[64px]" />
      <col className="w-[260px]" />
      <col className="w-[220px]" />
      <col className="w-[112px]" />
      <col className="w-[132px]" />
      <col className="w-[96px]" />
      <col className="w-[96px]" />
      <col className="w-[68px]" />
      <col className="w-[92px]" />
    </colgroup>
  );

  const renderUpdateMergeSourceRow = ({
    sourceId,
    displayIndex,
    groupId = "",
    mergeItemId = "",
  }) => {
    const sourceIndex = resolveUpdateSourceIndexById(sourceId);
    if (sourceIndex < 0) return null;
    const source = updateSourceVideos[sourceIndex];
    const isGroupedRow = Boolean(groupId);
    const activeMergeId = mergeItemId || sourceId;
    const mergeItem = !isGroupedRow
      ? updateMergeItems.find((i) => i.type === "SOURCE" && i.sourceId === sourceId)
      : null;
    const isStandalone = mergeItem?.standalone ?? false;
    const isDragging = isGroupedRow
      ? draggingUpdateMergeGroupSource.groupId === groupId &&
        draggingUpdateMergeGroupSource.sourceId === sourceId
      : draggingUpdateMergeItemId === activeMergeId;
    const partTitleText =
      source.sourceType === "BAIDU"
        ? source.remotePath || "网盘视频"
        : source.remotePartTitle ||
          (source.remoteBvid
            ? "未指定分P"
            : source.remoteVideoUrl
              ? "下载链接"
              : "-");
    const bindingSummary = formatSourceBindingSummary(source);

    return (
      <tr
        key={`${groupId || "single"}-${sourceId}`}
        data-update-merge-item-id={!isGroupedRow ? activeMergeId : undefined}
        data-update-merge-group-id={isGroupedRow ? groupId : undefined}
        data-update-merge-source-id={isGroupedRow ? sourceId : undefined}
        className={`border-t border-black/5 align-middle ${isDragging ? "bg-black/5" : "hover:bg-black/[0.015]"}`}
      >
        <td className="px-2 py-2 text-xs text-[var(--muted)]">
          <div className="flex items-center justify-center gap-1">
            <span
              className="cursor-grab select-none text-sm leading-none text-[var(--muted)]"
              onPointerDown={(event) => {
                if (isGroupedRow) {
                  handleUpdateMergeGroupSourcePointerDown(event, groupId, sourceId);
                  return;
                }
                handleUpdateMergeItemPointerDown(event, activeMergeId);
              }}
              style={{ touchAction: "none" }}
              title="拖动排序"
            >
              ≡
            </span>
            <span className="tabular-nums">{displayIndex}</span>
          </div>
        </td>
        <td className="px-2 py-2 text-center">
          <input
            type="checkbox"
            checked={updateMergeSelection.has(sourceId)}
            onChange={(event) => toggleUpdateMergeSelection(sourceId, event.target.checked)}
            disabled={groupedSourceIds.has(sourceId) || isStandalone}
          />
        </td>
        <td className="px-2 py-2 text-center">
          {!isGroupedRow ? (
            <input
              type="checkbox"
              title="独立分组"
              checked={isStandalone}
              onChange={() => toggleUpdateMergeStandalone(sourceId)}
            />
          ) : (
            <input type="checkbox" disabled checked={false} title="合并组内不可独立分组" />
          )}
        </td>
        <td className="px-2 py-2">
          <div className="flex items-center gap-1">
            <input
              value={source.sourceType === "BAIDU" ? source.remotePath || "" : source.sourceFilePath}
              onChange={(event) =>
                updateUpdateSource(
                  sourceIndex,
                  source.sourceType === "BAIDU" ? "remotePath" : "sourceFilePath",
                  event.target.value,
                )
              }
              title={source.sourceType === "BAIDU" ? source.remotePath || "" : source.sourceFilePath}
              placeholder="视频文件路径（必填）"
              className="h-8 min-w-0 flex-1 rounded-md border border-black/10 bg-white px-2 text-xs focus:border-[var(--accent)] focus:outline-none"
            />
            <button
              type="button"
              className="h-8 flex-none rounded-md border border-black/10 bg-white px-2 text-xs font-medium text-[var(--ink)] hover:border-black/20"
              onClick={() => handleUpdateSelectSourceFile(sourceIndex)}
            >
              本地
            </button>
            <button
              type="button"
              className="h-8 flex-none rounded-md border border-black/10 bg-white px-2 text-xs font-medium text-[var(--ink)] hover:border-black/20"
              onClick={() => openSourceRemotePicker(sourceIndex)}
            >
              网盘
            </button>
          </div>
        </td>
        <td className="px-2 py-2">
          <div className="space-y-1">
            <div className="flex items-center gap-1">
              <input
                value={resolveSourceRemoteInput(source)}
                onChange={(event) => updateUpdateSource(sourceIndex, "remoteBvid", event.target.value)}
                title={resolveSourceRemoteInput(source)}
                placeholder="可选：BV号或链接"
                className="h-8 min-w-0 flex-1 rounded-md border border-black/10 bg-white px-2 text-xs focus:border-[var(--accent)] focus:outline-none"
              />
              <button
                type="button"
                className="h-8 flex-none rounded-md border border-black/10 bg-white px-2 text-xs font-medium text-[var(--ink)] hover:border-black/20 disabled:cursor-not-allowed disabled:opacity-60"
                onClick={() =>
                  isDirectSourceInput(resolveSourceRemoteInput(source))
                    ? applySourceDownloadUrlBinding("update", sourceIndex)
                    : handleChooseSourceRemotePart("update", sourceIndex)
                }
                disabled={sourcePartPickerLoadingId === source.localId}
              >
                {sourcePartPickerLoadingId === source.localId
                  ? "查询中"
                  : isDirectSourceInput(resolveSourceRemoteInput(source))
                    ? "保存"
                    : "选分P"}
              </button>
            </div>
            {bindingSummary ? (
              <div className="truncate text-[11px] text-[var(--muted)]" title={bindingSummary}>
                {bindingSummary}
              </div>
            ) : null}
          </div>
        </td>
        <td className="px-2 py-2">
          <div className="truncate text-xs text-[var(--muted)]" title={partTitleText}>
            {partTitleText}
          </div>
        </td>
        <td className="px-2 py-2">
          {isGroupedRow ? (
            <div className="truncate text-xs text-[var(--muted)]">见合并组标题</div>
          ) : (
            <input
              value={source.uploadPartTitleMode === "CUSTOM" ? source.uploadPartTitle || "" : ""}
              onChange={(event) => updateUpdateSourceUploadTitle(sourceIndex, event.target.value)}
              maxLength={80}
              placeholder={
                updateSegmentationEnabled
                  ? "分段自动分P"
                  : updateUploadTitleHints.sourceTitleMap.get(sourceId) || "P1"
              }
              title={updateSegmentationEnabled ? "分段开启时使用自动分P标题" : "留空则按默认序号自动命名"}
              disabled={updateSegmentationEnabled}
              className="h-8 w-full rounded-md border border-black/10 bg-white px-2 text-xs focus:border-[var(--accent)] focus:outline-none disabled:cursor-not-allowed disabled:bg-black/5"
            />
          )}
        </td>
        <td className="px-2 py-2">
          <input
            value={source.startTime}
            onChange={(event) => updateUpdateSourceTime(sourceIndex, "startTime", event.target.value)}
            onBlur={() => normalizeUpdateSourceTime(sourceIndex, "startTime")}
            placeholder="00:00:00"
            className="h-8 w-full rounded-md border border-black/10 bg-white px-2 text-center font-mono text-xs tabular-nums focus:border-[var(--accent)] focus:outline-none"
          />
        </td>
        <td className="px-2 py-2">
          <input
            value={source.endTime}
            onChange={(event) => updateUpdateSourceTime(sourceIndex, "endTime", event.target.value)}
            onBlur={() => normalizeUpdateSourceTime(sourceIndex, "endTime")}
            placeholder="00:00:00"
            className="h-8 w-full rounded-md border border-black/10 bg-white px-2 text-center font-mono text-xs tabular-nums focus:border-[var(--accent)] focus:outline-none"
          />
        </td>
        <td className="px-2 py-2 text-center">
          <span
            className={`inline-block rounded-full px-2 py-0.5 text-[11px] font-medium ${
              groupedSourceIds.has(sourceId)
                ? "bg-[#EAF1FF] text-[#1F4FB8]"
                : isStandalone
                  ? "bg-[#E8F5EE] text-[#1F7A45]"
                  : "bg-black/5 text-[var(--muted)]"
            }`}
          >
            {groupedSourceIds.has(sourceId) ? "已合并" : isStandalone ? "独立" : "未合并"}
          </span>
        </td>
        <td className="px-2 py-2">
          <div className="flex items-center justify-center gap-1">
            <button
              type="button"
              className="h-7 rounded-md border border-black/10 bg-white px-2 text-[11px] font-medium text-[var(--ink)] hover:border-black/20"
              onClick={() => duplicateUpdateSource(sourceIndex)}
            >
              复制
            </button>
            <button
              type="button"
              className="h-7 rounded-md border border-[#E5B4AE] bg-white px-2 text-[11px] font-medium text-[#B42318] hover:bg-red-50"
              onClick={() => removeUpdateSource(sourceIndex)}
            >
              删除
            </button>
          </div>
        </td>
      </tr>
    );
  };

  const closeUpdateModal = () => {
    if (embed) {
      embed.onCancel();
      return;
    }
    setSubmissionView("list");
    resetUpdateState();
    setMessage("");
  };

  const toggleUpdateMergeSelection = (sourceId, checked) => {
    const grouped = buildGroupedSourceIdSet(updateMergeItems);
    if (grouped.has(sourceId)) {
      return;
    }
    const item = updateMergeItems.find(
      (candidate) => candidate.type === "SOURCE" && candidate.sourceId === sourceId,
    );
    if (item?.standalone) {
      return;
    }
    setUpdateMergeSelection((prev) => {
      const next = new Set(prev);
      if (checked) {
        next.add(sourceId);
      } else {
        next.delete(sourceId);
      }
      return next;
    });
  };

  const toggleUpdateMergeStandalone = (sourceId) => {
    setUpdateMergeItems((prev) =>
      prev.map((item) => {
        if (item.type !== "SOURCE" || item.sourceId !== sourceId) {
          return item;
        }
        const next = { ...item, standalone: !item.standalone };
        if (next.standalone) {
          setUpdateMergeSelection((selection) => {
            const nextSelection = new Set(selection);
            nextSelection.delete(sourceId);
            return nextSelection;
          });
        }
        return next;
      }),
    );
  };

  const createUpdateMergeGroup = () => {
    const selected = Array.from(updateMergeSelection);
    if (selected.length < 2) {
      setMessage("请至少选择两个源视频进行合并");
      return;
    }
    const selectedSet = new Set(selected);
    const orderedSelected = updateSourceVideos
      .map((item) => item.localId)
      .filter((id) => selectedSet.has(id));
    if (orderedSelected.length < 2) {
      setMessage("请选择有效的源视频进行合并");
      return;
    }
    const groupId = buildMergeGroupId();
    setUpdateMergeItems((prev) => {
      const next = [];
      let inserted = false;
      for (const item of prev) {
        if (item.type === "SOURCE" && selectedSet.has(item.sourceId)) {
          if (!inserted) {
            next.push({ id: groupId, type: "GROUP", sourceIds: orderedSelected });
            inserted = true;
          }
          continue;
        }
        next.push(item);
      }
      if (!inserted) {
        next.push({ id: groupId, type: "GROUP", sourceIds: orderedSelected });
      }
      return next;
    });
    setUpdateMergeSelection(new Set());
  };

  const releaseUpdateMergeGroup = (groupId) => {
    const normalizedGroupId = String(groupId || "").trim();
    if (!normalizedGroupId) {
      return;
    }
    setUpdateMergeItems((prev) => {
      const next = [];
      const releasedIds = [];
      for (const item of prev) {
        if (item.id !== normalizedGroupId || item.type !== "GROUP") {
          next.push(item);
          continue;
        }
        (item.sourceIds || []).forEach((sourceId) => {
          releasedIds.push(sourceId);
          next.push({ id: sourceId, type: "SOURCE", sourceId, standalone: false });
        });
      }
      if (releasedIds.length > 0) {
        setUpdateMergeSelection((selection) => {
          const filtered = new Set(selection);
          releasedIds.forEach((id) => filtered.delete(id));
          return filtered;
        });
      }
      return syncMergeItemsWithSources(updateSourceVideos, next);
    });
  };

  const addUpdateSource = () => {
    const next = [...updateSourceVideos, emptySource(updateSourceVideos.length)];
    setUpdateSourceVideos(next);
    setUpdateMergeItems((items) => syncMergeItemsWithSources(next, items));
  };

  const duplicateUpdateSource = (index) => {
    const target = updateSourceVideos[index];
    if (!target) {
      return;
    }
    const next = insertSourceBelow(updateSourceVideos, index, target);
    const clonedSource = next[index + 1];
    setUpdateSourceVideos(next);
    setUpdateMergeItems((items) => {
      const inserted =
        clonedSource?.localId && target.localId
          ? insertMergeItemClone(items, target.localId, clonedSource.localId)
          : items;
      return syncMergeItemsWithSources(next, inserted);
    });
    setUpdateMergeSelection((selection) => {
      const nextSelection = new Set(selection);
      if (clonedSource?.localId) {
        nextSelection.delete(clonedSource.localId);
      }
      return nextSelection;
    });
  };

  const updateUpdateSource = (index, field, value) => {
    setUpdateSourceVideos((prev) =>
      prev.map((item, idx) => {
        if (idx !== index) {
          return item;
        }
        if (field === "remoteBvid") {
          if (isDownloadUrlInput(value)) {
            return {
              ...item,
              remoteVideoUrl: value,
              remoteBvid: "",
              remoteAid: 0,
              remoteCid: 0,
              remotePartTitle: "",
            };
          }
          return {
            ...item,
            remoteVideoUrl: "",
            remoteBvid: value,
            remoteAid: 0,
            remoteCid: 0,
            remotePartTitle: "",
          };
        }
        return { ...item, [field]: value };
      }),
    );
  };

  const updateUpdateSourceUploadTitle = (index, value) => {
    setUpdateSourceVideos((prev) =>
      prev.map((item, idx) => (idx === index ? applyUploadTitle(item, value) : item)),
    );
  };

  const updateUpdateSourceTime = (index, field, value) => {
    setUpdateSourceVideos((prev) =>
      prev.map((item, idx) => {
        if (idx !== index) {
          return item;
        }
        return { ...item, [field]: value };
      }),
    );
  };

  const normalizeUpdateSourceTime = (index, field) => {
    setUpdateSourceVideos((prev) =>
      prev.map((item, idx) => {
        if (idx !== index) {
          return item;
        }
        const normalized = normalizeTimeValue(item[field], item.durationSeconds);
        if (!normalized) {
          return { ...item, [field]: formatDurationHms(0) };
        }
        return { ...item, [field]: normalized };
      }),
    );
  };

  const removeUpdateSource = (index) => {
    setUpdateSourceVideos((prev) => {
      const next = prev
        .filter((_, idx) => idx !== index)
        .map((item, idx) => ({ ...item, sortOrder: idx + 1 }));
      const removed = prev[index];
      setUpdateMergeItems((items) => syncMergeItemsWithSources(next, items));
      if (removed?.localId) {
        setUpdateMergeSelection((selection) => {
          const nextSelection = new Set(selection);
          nextSelection.delete(removed.localId);
          return nextSelection;
        });
      }
      return next;
    });
  };

  const buildUpdateWorkflowConfig = (mergeGroups = []) => {
    const prefix = updateSegmentPrefix.trim();
    const config = {
      enableSegmentation: updateSegmentationEnabled,
      segmentationConfig: {
        enabled: updateSegmentationEnabled,
        segmentDurationSeconds: updateWorkflowConfig.segmentationConfig.segmentDurationSeconds,
        preserveOriginal: updateWorkflowConfig.segmentationConfig.preserveOriginal,
      },
      segmentPrefix: prefix ? prefix : null,
    };
    if (Array.isArray(mergeGroups) && mergeGroups.length > 0) {
      config.mergeGroups = mergeGroups;
    }
    return config;
  };

  const handleUpdateSubmit = async () => {
    if (updateSubmitting) {
      return;
    }
    setMessage("");
    const taskId = updateTaskId.trim();
    if (!taskId) {
      setMessage("任务ID无效");
      return;
    }
    if (updateSegmentationEnabled) {
      const segmentDuration = updateWorkflowConfig.segmentationConfig.segmentDurationSeconds;
      if (segmentDuration < 30 || segmentDuration > 600) {
        setMessage("分段时长必须在 30-600 秒之间");
        return;
      }
    }
    const sourceValidation = validateSourceVideos({
      items: updateSourceVideos,
      parseHmsToSeconds,
      isVideoFilePath,
    });
    if (!sourceValidation.valid) {
      setMessage(sourceValidation.message);
      return;
    }
    const validSources = sourceValidation.validSources;
    const mergeGroups = buildMergeGroupsPayload(validSources, updateMergeItems);
    setUpdateSubmitting(true);
    try {
      const payload = {
        request: {
          taskId,
          baiduSyncEnabled: Boolean(updateBaiduSync.enabled),
          baiduSyncPath: updateBaiduSync.path || null,
          baiduSyncFilename: updateBaiduSync.filename || null,
          sourceVideos: validSources.map(buildSourceVideoPayload),
          workflowConfig: buildUpdateWorkflowConfig(mergeGroups),
        },
      };
      await invokeCommand("submission_update", payload);
      if (embed) {
        await embed.onDone(taskId);
        return;
      }
      closeUpdateModal();
      await loadTasks(statusFilter, currentPage, pageSize);
    } catch (error) {
      setMessage(error.message);
    } finally {
      setUpdateSubmitting(false);
    }
  };

  const handleUpdateSelectSourceFile = async (index) => {
    setMessage("");
    try {
      const selected = await openDialog({
        multiple: false,
        directory: false,
        filters: [
          {
            name: "视频文件",
            extensions: ["mp4", "mkv", "mov", "flv", "avi", "webm"],
          },
        ],
      });
      if (typeof selected !== "string") {
        return;
      }
      const duration = await invokeCommand("video_duration", { path: selected });
      const durationSeconds = Number(duration) || 0;
      setUpdateSourceVideos((prev) =>
        prev.map((item, idx) => {
          if (idx !== index) {
            return item;
          }
          const endTime = durationSeconds
            ? formatDurationHms(durationSeconds)
            : item.endTime;
          const startTime = normalizeTimeValue(item.startTime, durationSeconds) || "00:00:00";
          return {
            ...item,
            sourceType: "LOCAL",
            sourceFilePath: selected,
            remotePath: "",
            durationSeconds,
            startTime,
            endTime,
          };
        }),
      );
    } catch (error) {
      setMessage(error.message);
    }
  };

  const openUpdateImportModal = () => {
    if (!String(updateTaskId || "").trim()) {
      setMessage("任务ID无效");
      return;
    }
    if (!String(updateTaskDir || "").trim()) {
      setMessage("任务目录未就绪，请重新进入视频更新页面后重试");
      return;
    }
    setUpdateImportOpen(true);
    setUpdateImportInput("");
    setUpdateImportLoading(false);
    setUpdateImportResults([]);
    setUpdateImportSelection(new Set());
    setMessage("");
  };

  const updateTotalClipSeconds = updateSourceVideos.reduce((acc, item) => {
    const start = parseHmsToSeconds(item.startTime) ?? 0;
    const endRaw = parseHmsToSeconds(item.endTime) ?? 0;
    const end = clampTimeSeconds(endRaw, item.durationSeconds);
    const clipped = Math.max(0, end - clampTimeSeconds(start, item.durationSeconds));
    return acc + clipped;
  }, 0);

  const updateSegmentDurationSeconds =
    Number(updateWorkflowConfig.segmentationConfig.segmentDurationSeconds) || 0;

  const updateEstimatedSegments =
    updateSegmentationEnabled && updateSegmentDurationSeconds > 0
      ? Math.ceil(updateTotalClipSeconds / updateSegmentDurationSeconds)
      : 0;

  if (!(isUpdateView)) {
    return null;
  }

  return (
    <div className="rounded-2xl bg-white/80 p-6 shadow-sm ring-1 ring-black/5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <div className="text-sm font-semibold uppercase tracking-[0.2em] text-[var(--muted)]">
                视频更新
              </div>
              <div className="mt-1 text-xs text-[var(--muted)]">
                支持本地文件与远程分P混合配置，远程源视频会在下载完成后自动继续更新流程。
              </div>
            </div>
            <button
              className="rounded-full border border-black/10 bg-white px-3 py-1 text-xs font-semibold text-[var(--ink)]"
              onClick={backToList}
            >
              返回列表
            </button>
          </div>
          <div className="mt-4">
            {message ? (
              <div className="rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-700">
                {message}
              </div>
            ) : null}
            <div className="mt-4 grid gap-4">
              <div className="rounded-xl border border-black/5 bg-white/80 p-3">
                <div className="text-xs uppercase tracking-[0.2em] text-[var(--muted)]">
                  更新配置
                </div>
                <div className="mt-3 space-y-3 text-sm text-[var(--ink)]">
                  <div className="grid gap-2 lg:grid-cols-2">
                    <div className="space-y-1">
                      <div className="text-xs text-[var(--muted)]">分段前缀（可选）</div>
                      <input
                        value={updateSegmentPrefix}
                        onChange={(event) => setUpdateSegmentPrefix(event.target.value)}
                        placeholder="分段前缀"
                        className="w-full rounded-lg border border-black/10 bg-white/80 px-3 py-2 text-sm focus:border-[var(--accent)] focus:outline-none"
                      />
                    </div>
                  </div>
                  <div className="rounded-lg border border-black/5 bg-white/80 p-3">
                    <div className="text-xs uppercase tracking-[0.2em] text-[var(--muted)]">
                      百度网盘同步
                    </div>
                    <label className="mt-2 flex items-center gap-2 text-sm text-[var(--muted)]">
                      <input
                        type="checkbox"
                        checked={updateBaiduSync.enabled}
                        onChange={(event) =>
                          setUpdateBaiduSync((prev) => ({
                            ...prev,
                            enabled: event.target.checked,
                          }))
                        }
                      />
                      同步上传到百度网盘
                    </label>
                    {updateBaiduSync.enabled ? (
                      <div className="mt-3 grid gap-2 lg:grid-cols-2">
                        <div>
                          <div className="text-xs text-[var(--muted)]">远端路径</div>
                          <div className="mt-2 flex flex-wrap items-center gap-2 text-xs">
                            <div className="flex-1 rounded-lg border border-black/10 bg-white/80 px-3 py-2 text-[var(--ink)]">
                              {updateBaiduSync.path || defaultBaiduSyncPath || "/录播"}
                            </div>
                            <button
                              className="rounded-full border border-black/10 bg-white px-3 py-1 font-semibold text-[var(--ink)]"
                              onClick={() => handleOpenSyncPicker("update")}
                            >
                              选择目录
                            </button>
                          </div>
                        </div>
                        <div>
                          <div className="text-xs text-[var(--muted)]">上传文件名</div>
                          <input
                            value={updateBaiduSync.filename}
                            onChange={(event) =>
                              setUpdateBaiduSync((prev) => ({
                                ...prev,
                                filename: event.target.value,
                              }))
                            }
                            placeholder="文件名"
                            className="mt-2 w-full rounded-lg border border-black/10 bg-white/80 px-3 py-2 text-sm focus:border-[var(--accent)] focus:outline-none"
                          />
                        </div>
                      </div>
                    ) : null}
                  </div>
                  <div className="text-xs uppercase tracking-[0.2em] text-[var(--muted)]">
                    是否分段
                  </div>
                  <div className="flex flex-wrap gap-4 text-xs text-[var(--muted)]">
                    <label className="flex items-center gap-2">
                      <input
                        type="radio"
                        checked={updateSegmentationEnabled}
                        onChange={() => setUpdateSegmentationEnabled(true)}
                      />
                      需要分段
                    </label>
                    <label className="flex items-center gap-2">
                      <input
                        type="radio"
                        checked={!updateSegmentationEnabled}
                        onChange={() => setUpdateSegmentationEnabled(false)}
                      />
                      不需要分段
                    </label>
                  </div>
                  {updateSegmentationEnabled ? (
                    <div className="grid gap-2 lg:grid-cols-2">
                      <input
                        type="number"
                        value={updateWorkflowConfig.segmentationConfig.segmentDurationSeconds}
                        onChange={(event) =>
                          setUpdateWorkflowConfig((prev) => ({
                            ...prev,
                            segmentationConfig: {
                              ...prev.segmentationConfig,
                              segmentDurationSeconds: Number(event.target.value),
                            },
                          }))
                        }
                        placeholder="分段时长（秒）"
                        className="w-full rounded-lg border border-black/10 bg-white/80 px-3 py-2 text-sm focus:border-[var(--accent)] focus:outline-none"
                      />
                      <label className="flex items-center gap-2 text-xs text-[var(--muted)]">
                        <input
                          type="checkbox"
                          checked={updateWorkflowConfig.segmentationConfig.preserveOriginal}
                          onChange={(event) =>
                            setUpdateWorkflowConfig((prev) => ({
                              ...prev,
                              segmentationConfig: {
                                ...prev.segmentationConfig,
                                preserveOriginal: event.target.checked,
                              },
                            }))
                          }
                        />
                        保留合并视频
                      </label>
                    </div>
                  ) : null}
                  <div className="text-xs text-[var(--muted)]">
                    预计分段数：
                    {updateSegmentationEnabled ? updateEstimatedSegments : "不分段"}
                  </div>
                </div>
              </div>
              <div className="rounded-xl border border-black/5 bg-white/80 p-3">
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="text-xs uppercase tracking-[0.2em] text-[var(--muted)]">
                    源视频配置
                  </div>
                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      className="rounded-full border border-black/10 bg-white px-3 py-1 text-xs font-semibold text-[var(--ink)]"
                      onClick={openUpdateImportModal}
                    >
                      导入视频
                    </button>
                    <button
                      type="button"
                      className="rounded-full bg-[var(--accent)] px-3 py-1 text-xs font-semibold text-white"
                      onClick={addUpdateSource}
                    >
                      添加视频
                    </button>
                    <button
                      type="button"
                      className="rounded-full border border-black/10 bg-white px-3 py-1 text-xs font-semibold text-[var(--ink)] disabled:cursor-not-allowed disabled:opacity-60"
                      onClick={createUpdateMergeGroup}
                      disabled={updateMergeSelection.size < 2}
                    >
                      创建合并组
                    </button>
                  </div>
                </div>
                <div className="mt-3 overflow-x-auto rounded-xl border border-black/10 bg-white">
                  <table className="w-full min-w-[1228px] table-fixed text-left text-xs">
                    {renderTableColGroup()}
                    <thead className="bg-black/[0.04] text-[11px] font-semibold text-[var(--muted)]">
                      <tr>
                        <th className="px-2 py-2.5 text-center">序号</th>
                        <th className="px-2 py-2.5 text-center">选择</th>
                        <th className="px-2 py-2.5 text-center">独立分组</th>
                        <th className="px-2 py-2.5">视频文件 / 网盘路径</th>
                        <th className="px-2 py-2.5">BV号或下载链接</th>
                        <th className="px-2 py-2.5">分P标题</th>
                        <th className="px-2 py-2.5">上传分P标题</th>
                        <th className="px-2 py-2.5 text-center">开始时间</th>
                        <th className="px-2 py-2.5 text-center">结束时间</th>
                        <th className="px-2 py-2.5 text-center">状态</th>
                        <th className="px-2 py-2.5 text-center">操作</th>
                      </tr>
                    </thead>
                    <tbody>
                      {updateMergeItems.length === 0 ? (
                        <tr>
                          <td className="px-4 py-4 text-center text-xs text-[var(--muted)]" colSpan={11}>
                            暂无配置，请点击右上角「添加视频」或「导入视频」
                          </td>
                        </tr>
                      ) : (
                        updateMergeItems.map((item, index) => {
                          if (item.type === "GROUP") {
                            const groupSources = (item.sourceIds || []).filter(
                              (sourceId) => resolveUpdateSourceIndexById(sourceId) >= 0,
                            );
                            if (groupSources.length === 0) {
                              return null;
                            }
                            return (
                              <tr
                                key={`update-merge-group-${item.id}`}
                                data-update-merge-item-id={item.id}
                                className="border-t border-black/10"
                              >
                                <td className="p-0" colSpan={11}>
                                  <div className="border-y-2 border-[var(--accent)]/35 bg-[var(--accent)]/[0.02]">
                                    <div
                                      className="flex cursor-grab items-center justify-between border-b border-[var(--accent)]/25 bg-[var(--accent)]/10 px-3 py-1.5 text-xs text-[var(--muted)]"
                                      onPointerDown={(event) =>
                                        handleUpdateMergeItemPointerDown(event, item.id)
                                      }
                                      style={{ touchAction: "none" }}
                                    >
                                      <div className="flex items-center gap-2.5">
                                        <span className="select-none text-sm text-[var(--ink)]">≡</span>
                                        <span className="font-semibold text-[var(--ink)]">
                                          合并组 {index + 1}
                                        </span>
                                        <span className="rounded-full bg-white/80 px-2 py-0.5 text-[11px] text-[var(--muted)]">
                                          {groupSources.length} 个视频
                                        </span>
                                        <span className="text-[var(--muted)]">上传分P标题</span>
                                        <input
                                          value={
                                            item.uploadPartTitleMode === "CUSTOM"
                                              ? item.uploadPartTitle || ""
                                              : ""
                                          }
                                          onChange={(event) =>
                                            updateUpdateMergeGroupTitle(item.id, event.target.value)
                                          }
                                          onPointerDown={(event) => event.stopPropagation()}
                                          maxLength={80}
                                          placeholder={
                                            updateSegmentationEnabled
                                              ? "分段开启时自动分P"
                                              : updateUploadTitleHints.groupTitleMap.get(item.id) || "P1"
                                          }
                                          title={
                                            updateSegmentationEnabled
                                              ? "分段开启时使用自动分P标题"
                                              : "留空则按默认序号自动命名"
                                          }
                                          disabled={updateSegmentationEnabled}
                                          className="h-7 w-44 rounded-md border border-black/10 bg-white px-2 text-xs text-[var(--ink)] focus:border-[var(--accent)] focus:outline-none disabled:cursor-not-allowed disabled:bg-black/5"
                                        />
                                      </div>
                                      <button
                                        type="button"
                                        className="h-7 rounded-md border border-black/10 bg-white px-2.5 text-xs font-medium text-[var(--ink)] hover:border-black/20"
                                        onPointerDown={(event) => event.stopPropagation()}
                                        onClick={(event) => {
                                          event.stopPropagation();
                                          releaseUpdateMergeGroup(item.id);
                                        }}
                                      >
                                        解绑合并组
                                      </button>
                                    </div>
                                    <table className="w-full table-fixed text-left text-xs">
                                      {renderTableColGroup()}
                                      <tbody>
                                        {groupSources.map((sourceId, innerIndex) =>
                                          renderUpdateMergeSourceRow({
                                            sourceId,
                                            displayIndex: `${index + 1}.${innerIndex + 1}`,
                                            groupId: item.id,
                                          }),
                                        )}
                                      </tbody>
                                    </table>
                                  </div>
                                </td>
                              </tr>
                            );
                          }
                          return renderUpdateMergeSourceRow({
                            sourceId: item.sourceId,
                            displayIndex: index + 1,
                            mergeItemId: item.id,
                          });
                        })
                      )}
                    </tbody>
                  </table>
                </div>
              </div>
            </div>
            <div className="mt-4 flex flex-wrap gap-2">
              <button
                className="rounded-full bg-[var(--accent)] px-4 py-2 text-sm font-semibold text-white shadow-sm transition hover:brightness-110 disabled:cursor-not-allowed disabled:opacity-60"
                onClick={handleUpdateSubmit}
                disabled={updateSubmitting}
              >
                {updateSubmitting ? "提交中" : "提交更新"}
              </button>
            </div>
          </div>
        </div>
  );
}
