import { useEffect, useState } from "react";

import { invokeCommand } from "../../lib/tauri";
import { KeywordEditor } from "./CompetitorConfigModal";

/**
 * 转写纠错配置弹窗：语音识别把固定称呼认错时（“奶姐”认成“楠姐”），读转写时按表替换。
 * 配置只属于当前主播（roomId），不同主播互不影响。
 */
export default function AsrCorrectionsModal({ roomId, roomName, onClose }) {
  const [rules, setRules] = useState([]);
  const [builtin, setBuiltin] = useState([]);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [message, setMessage] = useState("");

  const toEditable = (list) =>
    (list || []).map((rule) => ({
      from: [...(rule.from || [])],
      to: rule.to || "",
      exceptNext: [...(rule.exceptNext || [])],
      showExcept: (rule.exceptNext || []).length > 0,
    }));

  useEffect(() => {
    let cancelled = false;
    (async () => {
      setLoading(true);
      try {
        const data = await invokeCommand("anchor_asr_corrections_get", { roomId });
        if (cancelled) return;
        setRules(toEditable(data?.rules));
        setBuiltin(data?.builtin || []);
      } catch (error) {
        if (!cancelled) setMessage(error?.message || "读取纠错表失败");
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [roomId]);

  const patchRule = (index, patch) => {
    setRules((prev) => prev.map((rule, i) => (i === index ? { ...rule, ...patch } : rule)));
  };

  const addWord = (index, field, value) => {
    const text = String(value || "").trim();
    if (!text) return;
    const rule = rules[index];
    if (rule[field].includes(text)) return;
    patchRule(index, { [field]: [...rule[field], text] });
  };

  const removeWord = (index, field, word) => {
    patchRule(index, { [field]: rules[index][field].filter((item) => item !== word) });
  };

  const addRule = () => {
    setRules((prev) => [...prev, { from: [], to: "", exceptNext: [], showExcept: false }]);
  };

  const removeRule = (index) => {
    setRules((prev) => prev.filter((_, i) => i !== index));
  };

  const save = async () => {
    if (saving) return;
    const incomplete = rules.findIndex((rule) => !rule.to.trim() || rule.from.length === 0);
    if (incomplete >= 0) {
      setMessage(`第 ${incomplete + 1} 条规则缺少错误写法或正确写法（错误写法输入后要按回车）`);
      return;
    }
    setSaving(true);
    setMessage("");
    try {
      const saved = await invokeCommand("anchor_asr_corrections_set", {
        roomId,
        rules: rules.map(({ from, to, exceptNext }) => ({ from, to: to.trim(), exceptNext })),
      });
      setRules(toEditable(saved));
      setMessage(`已保存 ${saved?.length ?? 0} 条规则`);
    } catch (error) {
      setMessage(error?.message || "保存失败");
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-6" onClick={onClose}>
      <div
        className="flex max-h-full w-[620px] flex-col rounded-2xl bg-white shadow-xl"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="flex items-start gap-3 border-b border-black/5 px-5 py-4">
          <div className="min-w-0 flex-1">
            <div className="text-base font-semibold text-[var(--ink)]">转写纠错</div>
            <div className="mt-0.5 text-xs text-[var(--muted)]">
              针对「{roomName || roomId}」· 语音识别把固定称呼认错时，按表自动替换
            </div>
          </div>
          <button className="h-8 w-8 rounded-lg text-[var(--muted)] hover:bg-black/5" onClick={onClose} aria-label="关闭">
            ×
          </button>
        </div>

        <div className="flex-1 overflow-y-auto px-5 py-4">
          <div className="mb-2 flex items-center gap-2">
            <span className="text-xs font-semibold text-[var(--ink)]">纠错规则</span>
            <span className="text-[11px] text-[var(--muted)]">按顺序替换；转写里出现任一错误写法就换成正确写法</span>
          </div>

          {loading ? (
            <div className="py-6 text-center text-xs text-[var(--muted)]">正在读取配置…</div>
          ) : rules.length === 0 ? (
            <div className="rounded-xl border border-dashed border-black/15 py-6 text-center text-xs text-[var(--muted)]">
              还没有配置纠错规则
            </div>
          ) : (
            <div className="space-y-2.5">
              {rules.map((rule, index) => (
                <div key={index} className="space-y-2.5 rounded-xl border border-black/10 bg-white p-3">
                  <div className="flex items-start gap-2">
                    <div className="min-w-0 flex-1">
                      <KeywordEditor
                        label="错误写法"
                        hint="识别出来的样子，可填多个"
                        keywords={rule.from}
                        onAdd={(value) => addWord(index, "from", value)}
                        onRemove={(word) => removeWord(index, "from", word)}
                      />
                    </div>
                    <button
                      className="mt-6 h-6 w-6 flex-none rounded text-[var(--muted)] hover:bg-[rgba(180,35,24,.1)] hover:text-[#b42318]"
                      onClick={() => removeRule(index)}
                      aria-label="删除规则"
                    >
                      ×
                    </button>
                  </div>
                  <div className="flex items-center gap-2">
                    <span className="text-[11.5px] font-semibold text-[var(--ink)]">正确写法</span>
                    <input
                      className="h-8 flex-1 rounded-lg border border-black/10 bg-white px-2.5 text-xs text-[var(--ink)] focus:border-[#00A1D6] focus:outline-none"
                      placeholder="如：奶姐"
                      value={rule.to}
                      onChange={(event) => patchRule(index, { to: event.target.value })}
                    />
                    {rule.showExcept ? null : (
                      <button
                        className="text-[11px] text-[#0b6d90] hover:underline"
                        onClick={() => patchRule(index, { showExcept: true })}
                      >
                        + 例外
                      </button>
                    )}
                  </div>
                  {rule.showExcept ? (
                    <KeywordEditor
                      label="例外"
                      hint="错误写法后面紧跟这些字时不替换，如“那姐”后跟“妹”"
                      keywords={rule.exceptNext}
                      onAdd={(value) => addWord(index, "exceptNext", value)}
                      onRemove={(word) => removeWord(index, "exceptNext", word)}
                    />
                  ) : null}
                </div>
              ))}
            </div>
          )}

          <button
            className="mt-2.5 h-9 w-full rounded-lg border border-dashed border-black/15 text-xs font-semibold text-[#1F5BD8] hover:border-[#1F5BD8]"
            onClick={addRule}
          >
            + 添加规则
          </button>

          {builtin.length > 0 ? (
            <div className="mt-4">
              <div className="mb-1.5 text-xs font-semibold text-[var(--ink)]">内置规则（所有主播通用）</div>
              <div className="rounded-lg border border-black/10 bg-[#fafbfc] px-3 py-2.5 text-xs leading-relaxed text-[var(--muted)]">
                {builtin.map((rule) => (
                  <div key={rule.to}>
                    {rule.from.join(" / ")} → <span className="font-semibold text-[var(--ink)]">{rule.to}</span>
                  </div>
                ))}
              </div>
            </div>
          ) : null}

          <div className="mt-4">
            <div className="mb-1.5 text-xs font-semibold text-[var(--ink)]">生效时间</div>
            <div className="rounded-lg border border-black/10 bg-[#fafbfc] px-3 py-2.5 text-xs leading-relaxed text-[var(--muted)]">
              保存后即生效，不用重新转写：重新打开评阅页即显示纠正后的字幕，之后的切片分析也用纠正后的转写。
              <br />
              已生成的标题、简介要
              <span className="mx-1 font-semibold text-[var(--ink)]">重跑该场切片</span>
              才更新；已提交的投稿要重新提交；手动改过的字幕以手动为准。
            </div>
          </div>
        </div>

        <div className="flex items-center gap-2 border-t border-black/5 px-5 py-3">
          {message ? <span className="text-[11.5px] text-[#9a4a0c]">{message}</span> : null}
          <div className="flex-1" />
          <button
            className="h-9 rounded-lg border border-black/10 bg-white px-4 text-sm text-[var(--ink)] hover:border-black/20"
            onClick={onClose}
          >
            取消
          </button>
          <button
            className="h-9 rounded-lg bg-[#1F5BD8] px-4 text-sm font-semibold text-white disabled:opacity-50"
            disabled={saving || loading}
            onClick={save}
          >
            {saving ? "保存中…" : "保存配置"}
          </button>
        </div>
      </div>
    </div>
  );
}
