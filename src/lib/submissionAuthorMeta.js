import { invokeCommand } from "./tauri";

function normalizeSource(source) {
  const bvid = String(source?.bvid || "").trim() || null;
  const aidValue = Number(source?.aid || 0);
  const aid = Number.isFinite(aidValue) && aidValue > 0 ? aidValue : null;
  const filePath = String(source?.filePath || "").trim() || null;
  return { bvid, aid, filePath };
}

export async function loadSubmissionAuthorMeta(sources) {
  const normalized = (sources || [])
    .map(normalizeSource)
    .filter((source) => source.bvid || source.aid || source.filePath);
  if (!normalized.length) {
    throw new Error("请先选择本地录播或B站视频投稿文件后再填充主播信息");
  }
  return invokeCommand("submission_author_meta", {
    request: { sources: normalized },
  });
}

export function buildAuthorMetaDescription(meta) {
  const data = meta || {};
  return [
    ["主播名称", data.streamerName],
    ["主播空间链接", data.spaceUrl],
    ["主播直播间链接", data.liveRoomUrl],
    ["直播时间", data.liveTime],
    ["直播标题", data.liveTitle],
  ]
    .map(([label, value]) => `${label}：${String(value || "").trim()}`)
    .join("\n");
}

const AUTHOR_META_FIELDS = [
  { label: "主播名称", key: "streamerName" },
  { label: "主播空间链接", key: "spaceUrl" },
  { label: "主播直播间链接", key: "liveRoomUrl" },
  { label: "直播时间", key: "liveTime" },
  { label: "直播标题", key: "liveTitle" },
];

function matchMetaLabel(trimmed) {
  return AUTHOR_META_FIELDS.find(
    ({ label }) =>
      trimmed.startsWith(`${label}：`) || trimmed.startsWith(`${label}:`),
  );
}

function parseMetaLineValue(line, label) {
  const match = String(line || "").match(
    new RegExp(`^\\s*${label}[：:]\\s*(.*)$`),
  );
  return match ? match[1].trim() : "";
}

export function hasAuthorMetaValue(meta) {
  return AUTHOR_META_FIELDS.some(
    ({ key }) => String(meta?.[key] || "").trim().length > 0,
  );
}

export function mergeAuthorMetaDescription(current, meta) {
  const lines = String(current || "").replace(/\r\n/g, "\n").split("\n");
  let suffixStart = lines.length;
  while (suffixStart > 0 && matchMetaLabel(lines[suffixStart - 1].trim())) {
    suffixStart -= 1;
  }
  const prefixLines = lines.slice(0, suffixStart);
  const existingValues = {};
  for (const line of lines.slice(suffixStart)) {
    const trimmed = line.trim();
    const field = matchMetaLabel(trimmed);
    if (!field) continue;
    existingValues[field.label] = parseMetaLineValue(trimmed, field.label);
  }
  const values = {};
  for (const { label, key } of AUTHOR_META_FIELDS) {
    const incoming = String(meta?.[key] || "").trim();
    const existing = String(existingValues[label] || "").trim();
    values[label] = incoming || existing;
  }
  const block = AUTHOR_META_FIELDS.map(
    ({ label }) => `${label}：${values[label]}`,
  ).join("\n");
  while (prefixLines.length && !prefixLines[prefixLines.length - 1].trim()) {
    prefixLines.pop();
  }
  const rest = prefixLines.join("\n").trim();
  return rest ? `${rest}\n${block}` : block;
}
