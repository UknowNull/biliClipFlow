#!/usr/bin/env node
// 下载封面去字可选模型（不随主安装包分发），输出到应用数据目录 models/inpaint。
// 用法：node scripts/fetch-inpaint-models.mjs [--dir <目录>] [--only migan|lama|lama_int8]

import { createHash } from "node:crypto";
import { createWriteStream } from "node:fs";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";

const BASE = process.env.HF_MIRROR || "https://hf-mirror.com";

const FILES = [
  {
    id: "migan",
    file: "migan_pipeline_v2.onnx",
    remote: "techycoder/migan-inpainting/resolve/main/migan_pipeline_v2.onnx",
    sha256: "6f1f3530a1a2324b19752018ce756088b07973cda8d7d890034ace5c8a48c40b",
  },
  {
    id: "lama",
    file: "lama_fp32.onnx",
    remote: "g-ronimo/lama/resolve/main/lama_fp32.onnx",
    sha256: "c4dadf60a359ceb3ec7c4c8eeaa222fa41098b227738cc0d3f9dce4b8ad8a3c7",
  },
  {
    id: "lama_int8",
    file: "lama_512_int8.onnx",
    remote: "g-ronimo/lama/resolve/main/lama_512_int8.onnx",
    sha256: "cab19978adc306622fe37ef60d4a52103b99c98141d499c2a2366a7ed1255dbe",
  },
];

function defaultDir() {
  if (process.platform === "darwin") {
    return path.join(
      os.homedir(),
      "Library",
      "Application Support",
      "com.tbw.biliclipflow",
      "models",
      "inpaint",
    );
  }
  if (process.platform === "win32") {
    return path.join(
      process.env.APPDATA || path.join(os.homedir(), "AppData", "Roaming"),
      "com.tbw.biliclipflow",
      "models",
      "inpaint",
    );
  }
  return path.join(os.homedir(), ".local", "share", "com.tbw.biliclipflow", "models", "inpaint");
}

function parseArgs(argv) {
  const options = { dir: defaultDir(), only: new Set() };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--dir") options.dir = path.resolve(argv[++i] || "");
    else if (arg === "--only") {
      for (const id of String(argv[++i] || "").split(",")) {
        if (id.trim()) options.only.add(id.trim());
      }
    }
  }
  return options;
}

async function download(url, target) {
  const response = await fetch(url, { redirect: "follow" });
  if (!response.ok || !response.body) {
    throw new Error(`下载失败 ${url}: HTTP ${response.status}`);
  }
  await fs.mkdir(path.dirname(target), { recursive: true });
  await pipeline(Readable.fromWeb(response.body), createWriteStream(target));
}

async function sha256File(filePath) {
  const hash = createHash("sha256");
  const handle = await fs.open(filePath, "r");
  try {
    const stream = handle.createReadStream();
    for await (const chunk of stream) hash.update(chunk);
  } finally {
    await handle.close();
  }
  return hash.digest("hex");
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  console.log(`模型输出目录：${options.dir}`);
  for (const item of FILES) {
    if (options.only.size && !options.only.has(item.id)) continue;
    const target = path.join(options.dir, item.file);
    try {
      const stat = await fs.stat(target);
      if (stat.size > 0) {
        console.log(`已存在，跳过：${item.file}`);
        continue;
      }
    } catch {
      // 继续下载
    }
    const url = `${BASE}/${item.remote}`;
    console.log(`下载 ${item.file} ...`);
    await download(url, target);
    const digest = await sha256File(target);
    if (digest !== item.sha256) {
      await fs.rm(target, { force: true });
      throw new Error(`校验失败 ${item.file}\n  期望 ${item.sha256}\n  实际 ${digest}`);
    }
    console.log(`  校验通过`);
  }
  console.log("封面去字模型准备完成");
}

main().catch((err) => {
  console.error(err.message || err);
  process.exitCode = 1;
});
