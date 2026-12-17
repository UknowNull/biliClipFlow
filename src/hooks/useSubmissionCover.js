import { useState } from "react";

export const SUBMISSION_COVER_RATIOS = {
  "16:9": {
    key: "16:9",
    label: "16:9",
    aspectRatio: 16 / 9,
    minWidth: 960,
    minHeight: 540,
    urlField: "coverUrl",
    dataUrlField: "coverDataUrl",
  },
  "4:3": {
    key: "4:3",
    label: "4:3",
    aspectRatio: 4 / 3,
    minWidth: 960,
    minHeight: 720,
    urlField: "cover43Url",
    dataUrlField: "cover43DataUrl",
  },
};

const DEFAULT_COVER_RATIO = "16:9";

function normalizeCoverUrl(value) {
  const raw = String(value || "").trim();
  if (!raw) {
    return "";
  }
  if (raw.startsWith("data:image/")) {
    return raw;
  }
  if (raw.startsWith("//")) {
    return `https:${raw}`;
  }
  if (raw.startsWith("http://")) {
    return `https://${raw.slice("http://".length)}`;
  }
  return raw;
}

export default function useSubmissionCover({
  openDialog,
  convertFileSrc,
  invokeCommand,
  setTaskForm,
  setMessage,
}) {
  const [coverRatio, setCoverRatio] = useState(DEFAULT_COVER_RATIO);
  const [coverPreviewUrls, setCoverPreviewUrls] = useState({
    "16:9": "",
    "4:3": "",
  });
  const [coverCropOpen, setCoverCropOpen] = useState(false);
  const [coverCropSourceUrl, setCoverCropSourceUrl] = useState("");
  const [coverCropSourcePath, setCoverCropSourcePath] = useState("");
  const [coverCropTargetRatio, setCoverCropTargetRatio] = useState(DEFAULT_COVER_RATIO);
  const [coverUploading, setCoverUploading] = useState(false);

  const ratioConfig = SUBMISSION_COVER_RATIOS[coverRatio] || SUBMISSION_COVER_RATIOS[DEFAULT_COVER_RATIO];
  const coverPreviewUrl = coverPreviewUrls[coverRatio] || "";

  const loadLocalCoverPreview = async (filePath) => {
    const dataUrl = await invokeCommand("submission_cover_local_preview", {
      request: {
        filePath,
      },
    });
    return String(dataUrl || "").trim();
  };

  const resetCoverState = () => {
    setCoverRatio(DEFAULT_COVER_RATIO);
    setCoverPreviewUrls({ "16:9": "", "4:3": "" });
    setCoverCropOpen(false);
    setCoverCropSourceUrl("");
    setCoverCropSourcePath("");
    setCoverCropTargetRatio(DEFAULT_COVER_RATIO);
    setCoverUploading(false);
  };

  const handleSelectCoverFile = async () => {
    setMessage("");
    try {
      const selected = await openDialog({
        multiple: false,
        directory: false,
        filters: [
          {
            name: "图片文件",
            extensions: ["jpg", "jpeg", "png", "webp"],
          },
        ],
      });
      if (typeof selected !== "string") {
        return;
      }
      const selectedPath = selected.trim();
      if (!selectedPath) {
        setMessage("封面文件路径无效，请重新选择");
        return;
      }
      let previewSource = "";
      try {
        previewSource = await loadLocalCoverPreview(selectedPath);
      } catch (error) {
        previewSource = String(convertFileSrc(selectedPath) || "");
        if (!previewSource) {
          throw error;
        }
        setMessage(
          `本地预览转换失败，已尝试直接加载文件：${error?.message || "未知错误"}`,
        );
      }
      if (!previewSource) {
        setMessage("封面预览地址生成失败，请重新选择");
        return;
      }
      setCoverCropTargetRatio(coverRatio);
      setCoverCropSourcePath(selectedPath);
      setCoverCropSourceUrl(previewSource);
      setCoverCropOpen(true);
    } catch (error) {
      setMessage(error.message || "选择封面失败");
    }
  };

  const handleCloseCoverCrop = () => {
    if (coverUploading) {
      return;
    }
    setCoverCropOpen(false);
    setCoverCropSourceUrl("");
    setCoverCropSourcePath("");
  };

  const handleCoverCropImageError = async () => {
    if (!coverCropSourcePath) {
      setMessage("封面预览加载失败，请重新选择图片");
      return;
    }
    if (coverCropSourceUrl.startsWith("data:image/")) {
      setMessage("封面预览加载失败，请重新选择图片");
      return;
    }
    try {
      const fallbackDataUrl = await loadLocalCoverPreview(coverCropSourcePath);
      if (!fallbackDataUrl) {
        throw new Error("封面预览地址为空");
      }
      setCoverCropSourceUrl(fallbackDataUrl);
      setMessage("封面预览已自动切换为兼容模式");
    } catch (error) {
      setMessage(error?.message || "封面预览加载失败，请重新选择图片");
    }
  };

  const handleConfirmCoverCrop = async ({ dataUrl, width, height, ratio }) => {
    if (coverUploading) {
      return;
    }
    const targetRatio = SUBMISSION_COVER_RATIOS[ratio]
      ? ratio
      : coverCropOpen
        ? coverCropTargetRatio
        : coverRatio;
    const config =
      SUBMISSION_COVER_RATIOS[targetRatio] || SUBMISSION_COVER_RATIOS[DEFAULT_COVER_RATIO];
    setCoverUploading(true);
    setMessage("");
    try {
      const coverUrl = await invokeCommand("submission_upload_cover", {
        request: {
          imageDataUrl: dataUrl,
        },
      });
      const normalizedCoverUrl = normalizeCoverUrl(coverUrl);
      setTaskForm((prev) => ({
        ...prev,
        [config.urlField]: normalizedCoverUrl,
        [config.dataUrlField]: dataUrl,
      }));
      // Use the local cropped image for instant preview in UI.
      setCoverPreviewUrls((prev) => ({
        ...prev,
        [config.key]: normalizeCoverUrl(dataUrl),
      }));
      setCoverCropOpen(false);
      setCoverCropSourceUrl("");
      setCoverCropSourcePath("");
      setMessage(`封面上传成功（${config.label} · ${width}x${height}）`);
    } catch (error) {
      setMessage(error?.message || "封面上传失败");
    } finally {
      setCoverUploading(false);
    }
  };

  const handleClearCover = () => {
    const config = ratioConfig;
    setTaskForm((prev) => ({
      ...prev,
      [config.urlField]: "",
      [config.dataUrlField]: "",
      ...(config.key === "16:9" ? { coverLocalPath: "" } : {}),
    }));
    setCoverPreviewUrls((prev) => ({ ...prev, [config.key]: "" }));
    setMessage(
      config.key === "4:3"
        ? "已清空 4:3 封面（投稿时将默认使用 16:9 封面）"
        : "已清空 16:9 封面",
    );
  };

  return {
    coverRatio,
    setCoverRatio,
    coverRatioConfig: ratioConfig,
    coverAspectRatio: ratioConfig.aspectRatio,
    coverMinWidth: ratioConfig.minWidth,
    coverMinHeight: ratioConfig.minHeight,
    coverCropOpen,
    coverCropSourceUrl,
    coverUploading,
    coverPreviewUrl,
    coverPreviewUrls,
    resetCoverState,
    handleSelectCoverFile,
    handleCloseCoverCrop,
    handleCoverCropImageError,
    handleConfirmCoverCrop,
    handleClearCover,
  };
}
