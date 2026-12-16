<div align="center">
  <img src="src-tauri/icons/icon.png" width="240" alt="biliClipFlow logo" />

  <h1>biliClipFlow</h1>
  <p>面向 Bilibili 录播的下载、剪辑、分段、投稿一体化桌面工具</p>

  <!-- 徽章占位，可按需替换为真实仓库链接 -->
  <!--
  <div>
    <img src="https://img.shields.io/github/stars/your-org/your-repo" />
    <img src="https://img.shields.io/github/v/release/your-org/your-repo" />
    <img src="https://img.shields.io/github/license/your-org/your-repo" />
  </div>
  -->
</div>

<hr />

## 项目描述

biliClipFlow 是一个基于 Tauri 的跨平台桌面应用，聚焦 Bilibili 主播录播的二次创作全流程：

- **录**：订阅主播，开播自动录制（支持指定日期），分段写入并自动转封装为 mp4
- **切**：本地语音识别 + 大模型，从整场录播里自动挑出精彩片段，评阅后一键投稿
- **观影 Reaction**：识别主播看番剧、电影、电视剧、UP 主视频的区间，按集/按视频拆分后直接投稿
- **对比**：跟踪竞品 UP 的切片投稿，定位自己漏切的内容并给出优化建议
- **投**：下载、剪辑、合并、分段、投稿、追加分 P、失败重试一条龙
- **存**：可选百度网盘同步与 B 站合集备份

## 技术栈

- **前端**：React 18 + Vite + Tailwind CSS
- **桌面端**：Tauri 2
- **后端**：Rust
- **数据**：SQLite（WAL）
- **多媒体/下载**：FFmpeg / FFprobe / aria2c / BaiduPCS-Go（内置二进制）
- **语音识别**：sherpa-onnx（SenseVoice / Paraformer / VAD，本地离线运行，模型包可在设置中下载或导入）
- **大模型**：兼容 OpenAI `chat/completions` 接口的任意服务（云端或本地），支持设置思考档位

## 实现功能

| 模块 | 状态 | 说明 |
| ---- | ---- | ---- |
| 主播订阅与直播录制 | ✅ 已完成 | 订阅、开播自动录制、指定日期录制、分段策略，录完自动转 mp4 |
| 录播管理 | ✅ 已完成 | 按场次管理录播，支持导入已有录播（宽松文件名 + 手动补全）、删除场次（可一并删除文件与切片） |
| 录播自动切片 | ✅ 已完成 | 弹幕密度 + 语音信号召回候选，大模型按话题切分整场并多维打分，生成标题与封面字 |
| 切片评阅 | ✅ 已完成 | 多轨时间轴剪辑、轨内字幕编辑、单条切片 AI 重提边界、封面编辑、批量投稿 |
| 观影 Reaction | ✅ 已完成 | 识别看番/影视/UP 视频区间并按集拆分，整场录播评阅（支持 flv），多选分集投稿或追加到已有稿件 |
| 竞品分析 | ✅ 已完成 | 自动扫描竞品 UP 投稿并下载转写，与自己的切片双屏对比，定位漏切原因 |
| 视频下载 | ✅ 已完成 | 分 P 选择、多分辨率/编码/格式，支持第三方视频下载链接 |
| 剪辑 / 合并 / 分段 | ✅ 已完成 | 起止时间裁剪、多段合并、按配置时长自动切段 |
| 视频投稿 | ✅ 已完成 | 新建投稿、视频更新（追加分 P）、下载+投稿、复杂合集、网盘源、失败重试与状态追踪 |
| 封面二次创作 | ✅ 已完成 | 从源视频抽帧加字、本地裁剪封面 |
| 视频同步 | ✅ 已完成 | 可选百度网盘同步 |
| 工具箱 | ✅ 已完成 | 格式转码（flv 转 mp4，mp4/mov 转 flv）、音视频合并、视频遮罩（项目级管理、硬件加速）、合集备份 |

### 录播自动切片

- 本地语音识别生成整场转写，可按主播配置转写纠错表
- 登记主播声纹后，可区分主播解说与原片对白，并按主播说话密度召回候选
- 识别主播念观众弹幕，把观众原话交给大模型参考
- 大模型精修时会顺带纠正字幕错字，发布文案中的违禁词入库前自动打码
- 切片标题统一加【主播名】前缀，可按主播单独开启自动切片

### 观影 Reaction

1. **识别**：按画面找出“主播在看内容”的区间，结合语音识别与大模型逐分钟标注作品名与集数
2. **拆分**：番剧/影视按集拆分，边界吸附到附近的黑场；UP 主视频由大模型通读字幕，按片头片尾与话题变化拆分。主播中途暂停聊几句不会把一个视频拆开，视频结束后的闲聊会自动剪掉
3. **评阅**：播放整场录播（多个录播文件首尾相接，进度条可流畅拖动）。刚播完还是 flv 的分段，首次打开时会自动转封装成可播放的缓存
4. **投稿**：支持单条或多选投稿，每个区间各自选择新建投稿或追加到已有稿件；表单与投稿页一致，会自动带出该主播上次的投稿设置

## 使用需求

- Node.js 18+
- pnpm 8+
- Rust stable
- Tauri 依赖（macOS 需安装 Xcode Command Line Tools）
- 需要 Bilibili 登录态（扫码/密码/短信等）
- 如启用百度网盘同步，需要百度网盘登录
- 如使用自动切片 / 观影 Reaction：需在「设置」中下载语音模型包，并配置大模型服务地址、密钥与模型名

> [!IMPORTANT]
> 资源解析与投稿依赖账号权限，请确保账号具备相应内容访问权限。

## 快速开始

开发模式：

```bash
pnpm install
pnpm tauri dev
```

Windows IDEA 本地调试（直接启动 WebView2 窗口，无需生成安装包）：

```bash
pnpm run tauri:dev:windows
```

Windows 生产模式验证（使用内嵌生产页面和 Release 后端，但不生成安装包）：

```bash
pnpm run tauri:release:windows
```

排查仅在安装包中出现的问题时应使用生产模式验证命令。以上命令必须在 Windows 环境执行；macOS 无法模拟 Windows WebView2 的渲染行为。

仅启动前端：

```bash
pnpm dev
```

构建与打包：

```bash
pnpm run tauri:build
```

> macOS DMG 生成依赖 `hdiutil`，需在非沙箱环境下执行。

如需指定 bundles，可先执行 `pnpm run install-bins`，再运行 `pnpm exec tauri build --bundles <bundles>`。

Windows 打包（自动拉取二进制，需在 Windows x64 环境执行）：

```bash
BIN_DOWNLOAD=1 pnpm exec tauri build --bundles nsis,msi
```

如果已手动准备二进制文件，可用 `BIN_SOURCE_DIR` 指向包含 `ffmpeg`/`ffprobe`/`aria2c`/`BaiduPCS-Go` 的目录。自动拉取默认仅支持 Windows x64。

## 运行数据位置（macOS）

- 数据目录：`~/Library/Application Support/<app-identifier>/`（对应 `tauri.conf.json` 中配置的 `identifier`）
- 数据库：`bili-clip-flow.sqlite3`
  - 数据库使用 WAL 模式，备份时需同时拷贝同目录下的 `-wal` 与 `-shm` 文件，或先退出应用再拷贝
- 日志：`app_debug.log` / `auth_debug.log` / `panic_debug.log`
- 识别缓存：录播目录下 `clips/.cache/`（转写、声纹、画面分析结果，重新识别时复用）
- Reaction 评阅播放缓存：应用缓存目录下 `reaction-play/`（flv 分段转封装结果，保留 3 天）

## 界面预览

### 主播订阅

![image-20260203150555830](.github/live.png)

### 视频下载

![image-20260203150717083](.github/download.png)

### 视频投稿

![image-20260203150730791](.github/publish.png)

### 百度网盘登录

![image-20260203150804766](.github/pan_login.png)

## 贡献

请参考 `CONTRIBUTING.md`。

## 许可与声明

- 协议：见 `LICENSE`
- 第三方组件：见 `THIRD_PARTY_NOTICES.md`

> 本项目仅用于学习与技术研究，请遵守平台服务协议及相关法律法规。
