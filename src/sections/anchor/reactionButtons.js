// Reaction 评阅页及其子页面的按钮样式，按功能区分：
// primary 投稿（最终动作）、run 识别（耗时任务）、preview 播放/跳转查看、edit 编辑区间、
// warn 标记不要/恢复、danger 删除、link 关闭等次要文字操作
const KIND = {
  primary: "border border-transparent bg-[#1F5BD8] font-semibold text-white hover:bg-[#1A4FC0]",
  run: "border border-[#1F7A45]/30 bg-[#E8F5EE] font-semibold text-[#1F7A45] hover:border-[#1F7A45]/60",
  preview: "border border-[#1F5BD8]/25 bg-[#EEF3FF] text-[#1F4FB8] hover:border-[#1F5BD8]/50",
  edit: "border border-black/10 bg-white text-[var(--ink)] hover:border-black/30",
  warn: "border border-[#C2410C]/25 bg-[#FFF4EC] text-[#B4500F] hover:border-[#C2410C]/50",
  danger: "border border-[#B42318]/30 bg-white text-[#B42318] hover:bg-[#FDECEC]",
  link: "text-[var(--muted)] hover:text-[var(--ink)] hover:underline",
};
const SIZE = {
  sm: "h-7 rounded-md px-2 text-xs",
  md: "h-8 rounded-lg px-3 text-sm",
  lg: "h-9 rounded-lg px-3 text-sm",
};

export const btn = (kind = "edit", size = "sm") =>
  `inline-flex shrink-0 items-center justify-center gap-1 whitespace-nowrap transition disabled:cursor-not-allowed disabled:opacity-45 ${
    kind === "link" ? "text-xs" : SIZE[size]
  } ${KIND[kind]}`;
