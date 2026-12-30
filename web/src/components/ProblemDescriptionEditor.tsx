import { useEffect, useMemo, useRef, useState } from 'react';
import { ImagePlus, Loader2, Maximize2, X } from 'lucide-react';
import { api } from '../api';
import {
  extractImageFiles,
  extractMarkdownImages,
  formatMarkdownImage,
  insertImageBlock,
  isSupportedImageFile,
  MAX_IMAGE_UPLOAD_BYTES,
  removeMarkdownImage,
  resolveUploadedImageUrl,
  sanitizeImageAlt,
  type ExtractedMarkdownImage,
} from '../utils/markdownImages';
import { Markdown } from './Markdown';

type EditorTab = 'write' | 'preview';

interface PendingUpload {
  id: number;
  placeholder: string;
  filename: string;
  objectUrl: string | null;
}

interface LightboxImage {
  src: string;
  alt: string;
  rawPath: string;
}

export interface ProblemDescriptionEditorProps {
  value: string;
  onChange: (next: string | ((prev: string) => string)) => void;
  disabled?: boolean;
  placeholder?: string;
  ariaLabel?: string;
  /** Where the caret starts when the editor mounts. */
  initialCaret?: number;
  onUploadingChange?: (uploading: boolean) => void;
  onUploadError?: (message: string) => void;
}

function createObjectUrlSafe(file: File): string | null {
  try {
    if (typeof URL !== 'undefined' && typeof URL.createObjectURL === 'function') {
      return URL.createObjectURL(file);
    }
  } catch {
    // Environments such as jsdom without createObjectURL simply skip the transient preview.
  }
  return null;
}

function revokeObjectUrlSafe(url: string | null) {
  if (!url) return;
  try {
    if (typeof URL !== 'undefined' && typeof URL.revokeObjectURL === 'function') {
      URL.revokeObjectURL(url);
    }
  } catch {
    // ignore cleanup errors
  }
}

/**
 * GitHub-style Markdown description box:
 * - Supports paste, drag-and-drop, and file-picker image uploads.
 * - Inserts an Agent-recognizable Markdown image path at the cursor while immediately rendering
 *   actual image previews inside the input box (plus Write / Preview tabs and full-size zoom).
 */
export function ProblemDescriptionEditor({
  value,
  onChange,
  disabled = false,
  placeholder = '描述问题现象、复现步骤或期望改动（支持 Markdown，可直接粘贴图片；也可粘贴 Issue 链接或 #42）',
  ariaLabel = '任务内容',
  initialCaret,
  onUploadingChange,
  onUploadError,
}: ProblemDescriptionEditorProps) {
  const [tab, setTab] = useState<EditorTab>('write');
  const [dragging, setDragging] = useState(false);
  const [pendingUploads, setPendingUploads] = useState<PendingUpload[]>([]);
  const [urlByPath, setUrlByPath] = useState<Map<string, string>>(() => new Map());
  const [failedImages, setFailedImages] = useState<Set<string>>(() => new Set());
  const [lightbox, setLightbox] = useState<LightboxImage | null>(null);

  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const uploadSeqRef = useRef(0);
  const dragDepthRef = useRef(0);
  const pendingUrlsRef = useRef<Set<string>>(new Set());

  const initialCaretRef = useRef(initialCaret);
  useEffect(() => {
    const caret = initialCaretRef.current;
    if (caret !== undefined) textareaRef.current?.setSelectionRange(caret, caret);
  }, []);

  const uploadingCount = pendingUploads.length;

  useEffect(() => {
    onUploadingChange?.(uploadingCount > 0);
  }, [uploadingCount, onUploadingChange]);

  useEffect(() => () => onUploadingChange?.(false), [onUploadingChange]);

  useEffect(() => {
    const urls = pendingUrlsRef.current;
    return () => {
      for (const url of urls) revokeObjectUrlSafe(url);
      urls.clear();
    };
  }, []);

  // Intercept Escape inside the lightbox before it reaches the enclosing Modal.
  useEffect(() => {
    if (!lightbox) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopImmediatePropagation();
        setLightbox(null);
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [lightbox]);

  const extractedImages = useMemo(() => extractMarkdownImages(value), [value]);

  const pendingByPlaceholder = useMemo(() => {
    const map = new Map<string, PendingUpload>();
    for (const p of pendingUploads) map.set(p.placeholder, p);
    return map;
  }, [pendingUploads]);

  const previewItems = useMemo(() => {
    return extractedImages.map((img) => {
      const pending = pendingByPlaceholder.get(img.raw);
      if (pending) {
        return {
          img,
          isUploading: true,
          previewSrc: pending.objectUrl ?? '',
          displayName: pending.filename,
        };
      }
      const previewSrc = resolveUploadedImageUrl(img.src, urlByPath);
      const displayName =
        img.alt.trim() || img.src.split(/[\\/]/).pop()?.split('?')[0] || 'image';
      return {
        img,
        isUploading: false,
        previewSrc,
        displayName,
      };
    });
  }, [extractedImages, pendingByPlaceholder, urlByPath]);

  const uploadFiles = (rawFiles: File[]) => {
    if (disabled || rawFiles.length === 0) return;

    const validFiles: File[] = [];
    for (const file of rawFiles) {
      if (!isSupportedImageFile(file)) {
        onUploadError?.(`不支持的文件格式：${file.name || file.type || '未知文件'}（仅支持 PNG、JPEG、GIF、WebP）`);
        continue;
      }
      if (file.size > MAX_IMAGE_UPLOAD_BYTES) {
        onUploadError?.(
          `图片 ${file.name || 'image'} 超过 ${MAX_IMAGE_UPLOAD_BYTES / (1024 * 1024)} MB 限制`,
        );
        continue;
      }
      validFiles.push(file);
    }
    if (validFiles.length === 0) return;

    // Switch back to write mode so the user sees the inserted path and live preview strip.
    setTab('write');

    const batch: Array<{ file: File; entry: PendingUpload }> = validFiles.map((file) => {
      uploadSeqRef.current += 1;
      const id = uploadSeqRef.current;
      const fallbackExt =
        file.type === 'image/jpeg'
          ? 'jpg'
          : file.type === 'image/webp'
            ? 'webp'
            : file.type === 'image/gif'
              ? 'gif'
              : 'png';
      const filename = sanitizeImageAlt(file.name || `pasted-image-${id}.${fallbackExt}`);
      const placeholder = `![Uploading ${filename}... #${id}]()`;
      const objectUrl = createObjectUrlSafe(file);
      if (objectUrl) pendingUrlsRef.current.add(objectUrl);
      return { file, entry: { id, placeholder, filename, objectUrl } };
    });

    setPendingUploads((prev) => [...prev, ...batch.map((b) => b.entry)]);

    const combinedBlock = batch.map((b) => b.entry.placeholder).join('\n');
    const ta = textareaRef.current;
    const selStart = ta ? ta.selectionStart : value.length;
    const selEnd = ta ? ta.selectionEnd : value.length;

    let nextCaret = selStart + combinedBlock.length;
    onChange((prev) => {
      const start = Math.min(selStart, prev.length);
      const end = Math.min(selEnd, prev.length);
      const res = insertImageBlock(prev, start, end, combinedBlock);
      nextCaret = res.caret;
      return res.next;
    });

    requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el && document.activeElement === el) {
        el.setSelectionRange(nextCaret, nextCaret);
      }
    });

    for (const { file, entry } of batch) {
      void api
        .uploadImage(file)
        .then((uploaded) => {
          const markdown = formatMarkdownImage(uploaded.filename || entry.filename, uploaded.path);
          setUrlByPath((prev) => {
            const next = new Map(prev);
            next.set(uploaded.path, uploaded.url);
            return next;
          });
          onChange((prev) =>
            prev.includes(entry.placeholder) ? prev.replace(entry.placeholder, markdown) : prev,
          );
        })
        .catch((err: unknown) => {
          onChange((prev) => {
            const idx = prev.indexOf(entry.placeholder);
            if (idx === -1) return prev;
            return removeMarkdownImage(prev, {
              start: idx,
              end: idx + entry.placeholder.length,
            });
          });
          const msg = err instanceof Error ? err.message : '图片上传失败';
          onUploadError?.(msg);
        })
        .finally(() => {
          setPendingUploads((prev) => prev.filter((item) => item.id !== entry.id));
          if (entry.objectUrl) {
            pendingUrlsRef.current.delete(entry.objectUrl);
            revokeObjectUrlSafe(entry.objectUrl);
          }
        });
    }
  };

  const handleRemoveImage = (img: ExtractedMarkdownImage) => {
    onChange((prev) => {
      if (prev.slice(img.start, img.end) === img.raw) {
        return removeMarkdownImage(prev, img);
      }
      const fallbackIdx = prev.indexOf(img.raw);
      if (fallbackIdx === -1) return prev;
      return removeMarkdownImage(prev, {
        start: fallbackIdx,
        end: fallbackIdx + img.raw.length,
      });
    });
  };

  const hasDragFiles = (dt: DataTransfer | null) =>
    Boolean(dt && Array.from(dt.types ?? []).includes('Files'));

  return (
    <div
      className={`overflow-hidden rounded-lg border bg-canvas transition-colors ${
        dragging
          ? 'border-accent ring-1 ring-accent/40'
          : 'border-line hover:border-line-strong focus-within:border-accent/70'
      }`}
      onDragEnter={(e) => {
        if (!hasDragFiles(e.dataTransfer)) return;
        e.preventDefault();
        dragDepthRef.current += 1;
        setDragging(true);
      }}
      onDragOver={(e) => {
        if (!hasDragFiles(e.dataTransfer)) return;
        e.preventDefault();
        e.dataTransfer.dropEffect = 'copy';
      }}
      onDragLeave={(e) => {
        if (!hasDragFiles(e.dataTransfer)) return;
        e.preventDefault();
        dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
        if (dragDepthRef.current === 0) setDragging(false);
      }}
      onDrop={(e) => {
        dragDepthRef.current = 0;
        setDragging(false);
        const files = extractImageFiles(e.dataTransfer);
        if (files.length === 0) return;
        e.preventDefault();
        uploadFiles(files);
      }}
    >
      {/* GitHub-style Write / Preview header + upload trigger */}
      <div className="flex items-center justify-between gap-2 border-b border-line bg-surface/70 px-2 py-1.5">
        <div role="tablist" aria-label="编辑器视图" className="flex items-center gap-1">
          <button
            type="button"
            role="tab"
            aria-selected={tab === 'write'}
            onClick={() => setTab('write')}
            className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
              tab === 'write'
                ? 'bg-raised text-fg'
                : 'text-muted hover:text-fg'
            }`}
          >
            编辑
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tab === 'preview'}
            onClick={() => setTab('preview')}
            className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors ${
              tab === 'preview'
                ? 'bg-raised text-fg'
                : 'text-muted hover:text-fg'
            }`}
          >
            预览
          </button>
        </div>

        <div className="flex items-center gap-2">
          {uploadingCount > 0 && (
            <span className="inline-flex items-center gap-1 text-xs text-accent">
              <Loader2 className="h-3 w-3 animate-spin" />
              上传中 ({uploadingCount})
            </span>
          )}
          <input
            ref={fileInputRef}
            type="file"
            accept="image/png,image/jpeg,image/gif,image/webp"
            multiple
            className="hidden"
            aria-label="选择图片文件"
            onChange={(e) => {
              const files = Array.from(e.target.files ?? []);
              e.target.value = '';
              if (files.length > 0) uploadFiles(files);
            }}
          />
          <button
            type="button"
            disabled={disabled}
            onClick={() => fileInputRef.current?.click()}
            className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-xs text-muted transition-colors hover:bg-raised hover:text-fg disabled:cursor-not-allowed disabled:opacity-45"
          >
            <ImagePlus className="h-3.5 w-3.5" />
            插入图片
          </button>
        </div>
      </div>

      {/* Main editor / preview area */}
      {tab === 'write' ? (
        <textarea
          ref={textareaRef}
          data-autofocus
          aria-label={ariaLabel}
          rows={12}
          disabled={disabled}
          value={value}
          onChange={(e) => onChange(e.target.value)}
          onPaste={(e) => {
            const files = extractImageFiles(e.clipboardData);
            if (files.length === 0) return;
            e.preventDefault();
            uploadFiles(files);
          }}
          placeholder={placeholder}
          className="block w-full resize-y bg-transparent px-3 py-2.5 text-[13px] leading-relaxed text-fg placeholder:text-faint focus:outline-none disabled:cursor-not-allowed disabled:opacity-50"
        />
      ) : (
        <div
          aria-label="问题描述预览"
          className="min-h-[156px] max-h-96 overflow-y-auto px-3 py-2.5"
        >
          {value.trim() ? (
            <Markdown text={value} />
          ) : (
            <p className="text-[13px] text-faint">暂无内容可预览</p>
          )}
        </div>
      )}

      {/* Embedded live image preview strip right inside the input box */}
      {tab === 'write' && previewItems.length > 0 && (
        <div
          aria-label="已插入图片预览"
          className="border-t border-line bg-surface/50 px-3 py-2.5"
        >
          <div className="mb-2 flex items-center justify-between text-[11px] text-faint">
            <span>框内图片预览（{previewItems.length}）</span>
            <span>点击查看大图，Agent 会自动读取图片</span>
          </div>
          <div className="flex flex-wrap gap-2.5">
            {previewItems.map(({ img, isUploading, previewSrc, displayName }) => {
              const failed = failedImages.has(previewSrc);
              return (
                <div
                  key={img.key}
                  className="group relative flex w-32 flex-col overflow-hidden rounded-lg border border-line bg-canvas"
                >
                  <button
                    type="button"
                    disabled={isUploading || !previewSrc || failed}
                    aria-label={`预览图片 ${displayName}`}
                    onClick={() =>
                      previewSrc &&
                      setLightbox({ src: previewSrc, alt: displayName, rawPath: img.src })
                    }
                    className="relative flex h-20 w-full items-center justify-center overflow-hidden bg-raised/50 text-faint disabled:cursor-default"
                  >
                    {previewSrc && !failed ? (
                      <img
                        src={previewSrc}
                        alt={displayName}
                        className={`h-full w-full object-cover transition-transform duration-150 ${
                          isUploading ? 'opacity-60' : 'group-hover:scale-[1.03]'
                        }`}
                        onError={() =>
                          setFailedImages((prev) => new Set(prev).add(previewSrc))
                        }
                      />
                    ) : (
                      <span className="px-2 text-center text-[11px] text-faint">
                        {isUploading ? '上传中...' : '无法加载预览'}
                      </span>
                    )}

                    {isUploading ? (
                      <span className="absolute inset-0 flex items-center justify-center bg-canvas/55">
                        <Loader2 className="h-4 w-4 animate-spin text-accent" />
                      </span>
                    ) : (
                      previewSrc &&
                      !failed && (
                        <span className="pointer-events-none absolute bottom-1 right-1 rounded bg-canvas/80 p-1 text-fg opacity-0 transition-opacity group-hover:opacity-100">
                          <Maximize2 className="h-3 w-3" />
                        </span>
                      )
                    )}
                  </button>

                  <div className="flex items-center justify-between gap-1 border-t border-line px-1.5 py-1">
                    <span
                      title={img.src || displayName}
                      className="min-w-0 truncate text-[11px] text-muted"
                    >
                      {displayName}
                    </span>
                  </div>

                  {!isUploading && (
                    <button
                      type="button"
                      aria-label={`移除图片 ${displayName}`}
                      title="移除此图片"
                      onClick={() => handleRemoveImage(img)}
                      className="absolute right-1 top-1 flex h-5 w-5 items-center justify-center rounded-full bg-canvas/85 text-muted shadow-sm transition-colors hover:bg-danger hover:text-white"
                    >
                      <X className="h-3 w-3" />
                    </button>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* Subtle footer hint */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line bg-surface/40 px-3 py-1.5 text-[11px] text-faint">
        <span>
          {dragging
            ? '松开鼠标即可上传图片并插入路径'
            : '支持 Markdown；直接粘贴或拖拽图片自动上传并插入 Agent 可识别路径'}
        </span>
        {previewItems.length > 0 && (
          <span className="tabular-nums text-muted">
            已附带 {previewItems.length} 张图片
          </span>
        )}
      </div>

      {/* Full-size image lightbox */}
      {lightbox && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={`查看大图 ${lightbox.alt}`}
          className="fixed inset-0 z-[60] flex items-center justify-center bg-black/80 p-6 animate-fb-fade"
          onMouseDown={(e) => {
            if (e.target === e.currentTarget) setLightbox(null);
          }}
        >
          <div className="relative flex max-h-[88vh] max-w-[88vw] flex-col overflow-hidden rounded-xl border border-line-strong bg-surface shadow-2xl">
            <div className="flex items-center justify-between gap-4 border-b border-line px-4 py-2.5">
              <div className="min-w-0">
                <div className="truncate text-[13px] font-medium text-fg">{lightbox.alt}</div>
                {lightbox.rawPath && (
                  <div className="truncate font-mono text-[11px] text-faint">
                    {lightbox.rawPath}
                  </div>
                )}
              </div>
              <button
                type="button"
                aria-label="关闭大图预览"
                onClick={() => setLightbox(null)}
                className="fb-icon-btn -mr-1"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="flex items-center justify-center overflow-auto bg-canvas p-4">
              <img
                src={lightbox.src}
                alt={lightbox.alt}
                className="max-h-[74vh] max-w-full rounded-lg object-contain"
              />
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
