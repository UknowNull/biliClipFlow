import { invokeCommand } from "../../lib/tauri";

// 切片封面：只保存画面帧和各文字块的参数，投稿时按参数渲染成图片。
// 坐标是文字块中心占画面宽高的百分比；字号、描边按 1080p 画面的像素记，渲染时按实际高度缩放。
export const COVER_FONTS = [
  { value: "sourcehan", label: "思源黑体 Heavy", family: "CoverSourceHan" },
  { value: "puhuiti", label: "阿里巴巴普惠体 Heavy", family: "CoverPuHuiTi" },
];
// 默认排版取自竞品封面统计（2026-12，91 张）：横排 2~4 行，连成一块压在画面中下部；白字黑边为主，
// 隔行换黄字或绿字强调；行高约占画面 15%~18%，行数越多字越小
const WHITE = { fill: "#FFFFFF", stroke: "#111111" };
const YELLOW = { fill: "#FFE033", stroke: "#111111" };
const GREEN = { fill: "#4CD964", stroke: "#111111" };
const LAYOUTS = {
  1: { size: 165, styles: [WHITE] },
  2: { size: 160, styles: [WHITE, YELLOW] },
  3: { size: 150, styles: [WHITE, YELLOW, GREEN] },
  4: { size: 140, styles: [WHITE, YELLOW, WHITE, GREEN] },
};
// 行距为字号的 1.25 倍（含描边，竞品约 1.2~1.3）；最后一行中心压在画面 85% 高度（单行放在 70%），从下往上排
const LINE_GAP = 1.25;
const LAST_LINE_Y = 85;
// 按 1080p 估算一行的宽度（单位：字号）：汉字和全角符号算 1，半角字符算 0.55
const textUnits = (text) => Array.from(text).reduce((n, ch) => n + (ch.charCodeAt(0) < 0x2000 ? 0.55 : 1), 0);
// 竖排：逐字从上往下排，字距为字号的 1.05 倍；句读符号挪到字格右上角
const V_LINE = 1.05;
const V_PUNCT = "，。、．,.";
const fontOf = (spec) => (COVER_FONTS.find((f) => f.value === spec.font) || COVER_FONTS[0]).family;

export async function ensureCoverFonts() {
  await Promise.all(COVER_FONTS.map((f) => document.fonts.load(`900 100px "${f.family}"`).catch(() => null)));
}

/** 封面最多几行：再多字号就压得太小（竞品 2~4 行） */
const MAX_COVER_LINES = 4;
// 单行超过几个字（半角算半个）就尝试在句中标点处拆行，与后端 COVER_MAX_LINE_CHARS 一致
const MAX_LINE_UNITS = 10;
const LINE_BREAK_PUNCT = "？！，。；：?!,;";

// 按空白分段；两侧都是字母数字的空白（英文单词之间）合成一个空格、不分段，与后端 cover_lines 一致。
// 不用正则后行断言：旧版 Safari / WKWebView 不支持，整个模块会加载失败
const isAlnum = (ch) => /^[A-Za-z0-9]$/.test(ch || "");
const splitOnSpaces = (text) => {
  const chars = Array.from(String(text || "").trim());
  const lines = [""];
  chars.forEach((ch, i) => {
    if (!/\s/.test(ch)) {
      lines[lines.length - 1] += ch;
      return;
    }
    const prev = chars.slice(0, i).reverse().find((c) => !/\s/.test(c));
    const next = chars.slice(i + 1).find((c) => !/\s/.test(c));
    const cur = lines[lines.length - 1];
    if (isAlnum(prev) && isAlnum(next)) {
      if (!cur.endsWith(" ")) lines[lines.length - 1] = `${cur} `;
    } else if (cur) {
      lines.push("");
    }
  });
  return lines.map((t) => t.trim()).filter(Boolean);
};

/**
 * 封面文字按空格分段，每段一个文字块；英文单词之间的空格（两侧都是字母或数字）不分段。
 * 超过 4 段时反复把合起来最短的相邻两段并成一行，直到 4 行以内。
 */
export const splitCoverText = (text) => {
  const lines = splitOnSpaces(text);
  while (lines.length > MAX_COVER_LINES) {
    let best = 0;
    for (let i = 1; i < lines.length - 1; i += 1) {
      if (textUnits(lines[i]) + textUnits(lines[i + 1]) < textUnits(lines[best]) + textUnits(lines[best + 1])) best = i;
    }
    const [a, b] = [lines[best], lines[best + 1]];
    lines.splice(best, 2, /[A-Za-z0-9]$/.test(a) && /^[A-Za-z0-9]/.test(b) ? `${a} ${b}` : a + b);
  }
  // 行数还有余量时，超过 10 个字的行在中间的标点后拆成两行（如“我接句细说？细说不可能”）
  for (let i = 0; i < lines.length && lines.length < MAX_COVER_LINES; i += 1) {
    const chars = Array.from(lines[i]);
    if (textUnits(lines[i]) <= MAX_LINE_UNITS) continue;
    let cut = -1;
    chars.forEach((ch, k) => {
      if (k > 0 && k < chars.length - 1 && LINE_BREAK_PUNCT.includes(ch) && (cut < 0 || Math.abs(k + 1 - chars.length / 2) < Math.abs(cut - chars.length / 2))) cut = k + 1;
    });
    if (cut > 0) {
      lines.splice(i, 1, chars.slice(0, cut).join(""), chars.slice(cut).join(""));
      i -= 1;
    }
  }
  return lines;
};

/**
 * 默认排版：每行一个文字块，上下排在人物区域另一侧（没标人物区域时放在左侧）；
 * 各行连成一块压在画面中下部，字号、配色按行数套用竞品常见版式，字太多放不下时缩小字号。
 * personBox 为 {x, y, w, h}（百分比）
 */
export function layoutBlocks(texts, personBox, prev = []) {
  const box = personBox || { x: 55, y: 0, w: 45, h: 100 };
  // 文字放在人物区域另一侧，并伸进人物框靠文字一侧的三成：竞品的字会压住人物身体
  // （右边界中位在画面 75%），这个范围到不了脸
  const onLeft = box.x >= 100 - box.x - box.w;
  const [from, to] = onLeft ? [2, box.x + box.w * 0.3] : [box.x + box.w * 0.7, 98];
  const n = Math.max(1, texts.length);
  const layout = LAYOUTS[n] || {
    size: Math.max(90, Math.round(650 / n)),
    styles: Array.from({ length: n }, (_, i) => (i % 2 ? YELLOW : WHITE)),
  };
  // 整张封面统一字号，取最长一行放得下的最大值（画面按 16:9 算，扣掉两侧描边）
  const longest = Math.max(1, ...texts.map(textUnits));
  const size = Math.max(60, Math.min(layout.size, Math.floor((((to - from) / 100) * 1920 - 20) / longest)));
  // 各行连成一块，不留空档；行数多到顶出画面时整体下移
  const gap = ((size * LINE_GAP) / 1080) * 100;
  const last = n === 1 ? 70 : LAST_LINE_Y;
  const top = Math.max(gap / 2 + 2, last - gap * (n - 1));
  return texts.map((text, i) => ({
    text,
    x: (from + to) / 2,
    y: Math.round((top + gap * i) * 10) / 10,
    size,
    rotate: 0,
    strokeWidth: 10,
    ...layout.styles[i],
    ...(prev[i] ? { fill: prev[i].fill, stroke: prev[i].stroke, strokeWidth: prev[i].strokeWidth } : {}),
  }));
}

/** 在画布上按参数画出封面（图片已加载） */
export function drawCover(ctx, width, height, img, spec, fitMode = "cover") {
  ctx.clearRect(0, 0, width, height);
  if (img) {
    if (fitMode === "contain") {
      // 完整保留画面内容，按比例缩放后居中，剩余区域填充黑边
      ctx.fillStyle = "#000";
      ctx.fillRect(0, 0, width, height);
      const scale = Math.min(width / img.width, height / img.height);
      const w = img.width * scale;
      const h = img.height * scale;
      ctx.drawImage(img, (width - w) / 2, (height - h) / 2, w, h);
    } else {
      // 按画面比例铺满，多出的部分居中裁掉
      const scale = Math.max(width / img.width, height / img.height);
      const w = img.width * scale;
      const h = img.height * scale;
      ctx.drawImage(img, (width - w) / 2, (height - h) / 2, w, h);
    }
  }
  const k = height / 1080;
  const family = fontOf(spec);
  for (const b of spec.blocks || []) {
    ctx.save();
    ctx.translate((b.x / 100) * width, (b.y / 100) * height);
    ctx.rotate(((b.rotate || 0) * Math.PI) / 180);
    ctx.font = `900 ${b.size * k}px "${family}"`;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.lineJoin = "round";
    const size = b.size * k;
    const chars = b.vertical ? Array.from(b.text) : [b.text];
    const step = size * V_LINE;
    chars.forEach((ch, i) => {
      const punct = b.vertical && V_PUNCT.includes(ch);
      const x = punct ? size * 0.3 : 0;
      const y = b.vertical ? (i - (chars.length - 1) / 2) * step - (punct ? size * 0.3 : 0) : 0;
      if (b.strokeWidth > 0) {
        ctx.strokeStyle = b.stroke;
        ctx.lineWidth = b.strokeWidth * 2 * k;
        ctx.strokeText(ch, x, y);
      }
      ctx.fillStyle = b.fill;
      ctx.fillText(ch, x, y);
    });
    ctx.restore();
  }
}

/** 文字块在画面上占的宽高（百分比，未旋转），用于编辑器的选中框 */
export function measureBlock(spec, block, width, height) {
  const ctx = measureBlock.ctx || (measureBlock.ctx = document.createElement("canvas").getContext("2d"));
  const k = height / 1080;
  ctx.font = `900 ${block.size * k}px "${fontOf(spec)}"`;
  const pad = block.strokeWidth * 2 * k;
  const size = block.size * k;
  const n = Array.from(block.text).length;
  const w = (block.vertical ? size * 1.1 : ctx.measureText(block.text).width) + pad;
  const h = (block.vertical ? n * size * V_LINE : size * 1.2) + pad;
  return { w: (w / width) * 100, h: (h / height) * 100 };
}

export const loadImage = (src) =>
  new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error("加载封面画面失败"));
    img.src = src;
  });

/** 投稿用：按参数渲染 1920×1080 的 JPG（data URL） */
export async function renderCoverDataUrl(spec) {
  await ensureCoverFonts();
  const img = await loadImage(await invokeCommand("anchor_clip_cover_image", { path: spec.frame.path }));
  const canvas = document.createElement("canvas");
  canvas.width = 1920;
  canvas.height = 1080;
  drawCover(canvas.getContext("2d"), canvas.width, canvas.height, img, spec);
  return canvas.toDataURL("image/jpeg", 0.92);
}
