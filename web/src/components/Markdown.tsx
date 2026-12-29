import { createContext, useContext, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import ReactMarkdown, { defaultUrlTransform, type Components } from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { resolveUploadedImageUrl } from '../utils/markdownImages';
import { useImagePreview } from './imagePreviewContext';

const LinkHrefContext = createContext<string | undefined>(undefined);

/**
 * GitHub bodies mix HTML into Markdown. Raw HTML is never rendered here, so keep what matters
 * (images, line breaks) as Markdown and drop comments and wrappers. Code is left alone.
 */
function htmlToMarkdown(text: string): string {
  return text
    .split(/(```[\s\S]*?(?:```|$)|`[^`\n]*`)/)
    .map((part, i) =>
      i % 2 === 1
        ? part
        : part
            .replace(/<!--[\s\S]*?-->/g, '')
            .replace(/<img\b[^>]*>/gi, (tag) => {
              const attr = (name: string) =>
                tag.match(new RegExp(`\\b${name}=["']([^"']*)["']`, 'i'))?.[1] ?? '';
              return attr('src') ? `![${attr('alt').replace(/[[\]]/g, '')}](${attr('src')})` : '';
            })
            .replace(/<br\s*\/?>/gi, '\n')
            .replace(/<\/?(?:details|summary|p|div|center)\b[^>]*>/gi, '\n'),
    )
    .join('');
}

/**
 * Attachments of private repositories only load on GitHub itself, so remote images stay a link
 * until loaded. Local FlowBench uploads are served by the same daemon and render directly.
 * Inside an `ImagePreviewProvider`, loaded/local images open in the in-window preview gallery.
 */
function MarkdownImage({ src, alt }: { src?: string; alt?: string }) {
  const id = useId();
  const preview = useImagePreview();
  const parentHref = useContext(LinkHrefContext);
  const triggerRef = useRef<HTMLElement | null>(null);
  const imgRef = useRef<HTMLImageElement | null>(null);
  const [loadedSrc, setLoadedSrc] = useState<string | null>(null);
  const [failedSrc, setFailedSrc] = useState<string | null>(null);

  const resolved = src ? resolveUploadedImageUrl(src) : '';
  const isLocalUpload = resolved.startsWith('/api/v1/uploads/');
  const loaded = Boolean(resolved) && loadedSrc === resolved;
  const failed = Boolean(resolved) && failedSrc === resolved;

  const resolvedParentHref = parentHref ? resolveUploadedImageUrl(parentHref) : '';
  const linkedElsewhere = Boolean(
    parentHref && resolvedParentHref && resolvedParentHref !== resolved,
  );
  const canPreview = Boolean(
    preview && resolved && !failed && !linkedElsewhere && (isLocalUpload || loaded),
  );

  // Detect already-cached remote images that completed before React attached onLoad.
  useEffect(() => {
    if (!resolved || isLocalUpload || loaded || failed) return;
    const img = imgRef.current;
    if (img && img.complete && img.naturalWidth > 0) {
      setLoadedSrc(resolved);
    }
  }, [resolved, isLocalUpload, loaded, failed]);

  useLayoutEffect(() => {
    if (!preview || !canPreview || !resolved) return;
    preview.registerImage({
      id,
      src: resolved,
      alt: alt ?? '',
      rawSrc: src,
      isLocalUpload,
      element: triggerRef.current,
    });
    return () => {
      preview.unregisterImage(id);
    };
  }, [preview, canPreview, id, resolved, alt, src, isLocalUpload]);

  if (!src || !resolved) return null;

  if (canPreview && preview) {
    const imgNode = (
      <img
        ref={imgRef}
        src={resolved}
        alt={alt ?? ''}
        loading={isLocalUpload ? 'lazy' : undefined}
        referrerPolicy={isLocalUpload ? undefined : 'no-referrer'}
        onError={() => setFailedSrc(resolved)}
        className="transition-colors group-hover:border-line-strong"
      />
    );
    const label = alt ? `预览图片：${alt}` : '预览图片';

    if (parentHref) {
      return (
        <span
          ref={(node) => {
            triggerRef.current = node;
          }}
          role="button"
          tabIndex={0}
          aria-label={label}
          onClick={(e) => {
            e.preventDefault();
            e.stopPropagation();
            preview.openImage(id);
          }}
          onKeyDown={(e) => {
            if (e.key === 'Enter' || e.key === ' ') {
              e.preventDefault();
              e.stopPropagation();
              preview.openImage(id);
            }
          }}
          className="group inline-block max-w-full cursor-zoom-in rounded-lg align-top"
        >
          {imgNode}
        </span>
      );
    }

    return (
      <button
        ref={(node) => {
          triggerRef.current = node;
        }}
        type="button"
        aria-label={label}
        onClick={() => preview.openImage(id)}
        className="group inline-block max-w-full cursor-zoom-in rounded-lg border-0 bg-transparent p-0 text-left align-top"
      >
        {imgNode}
      </button>
    );
  }

  const content = isLocalUpload ? (
    failed ? (
      `查看图片${alt ? `：${alt}` : ''}`
    ) : (
      <img
        ref={imgRef}
        src={resolved}
        alt={alt ?? ''}
        loading="lazy"
        onError={() => setFailedSrc(resolved)}
      />
    )
  ) : (
    <>
      {!loaded && `查看图片${alt ? `：${alt}` : ''}`}
      <img
        ref={imgRef}
        src={resolved}
        alt={alt ?? ''}
        hidden={!loaded}
        referrerPolicy="no-referrer"
        onLoad={() => setLoadedSrc(resolved)}
        onError={() => setFailedSrc(resolved)}
      />
    </>
  );

  if (parentHref) {
    return content;
  }

  return (
    <a href={resolved} target="_blank" rel="noreferrer">
      {content}
    </a>
  );
}

function transformMarkdownUrl(url: string, key: string): string {
  if (key === 'src') {
    const resolved = resolveUploadedImageUrl(url);
    if (resolved.startsWith('/api/v1/uploads/')) return resolved;
  }
  return defaultUrlTransform(url);
}

const COMPONENTS: Components = {
  a: ({ href, children }) => (
    <LinkHrefContext.Provider value={href}>
      <a href={href} target="_blank" rel="noreferrer">
        {children}
      </a>
    </LinkHrefContext.Provider>
  ),
  img: ({ src, alt }) => (
    <MarkdownImage src={typeof src === 'string' ? src : undefined} alt={alt} />
  ),
  table: ({ children }) => (
    <div className="overflow-x-auto">
      <table>{children}</table>
    </div>
  ),
};

export function Markdown({ text, className = '' }: { text: string; className?: string }) {
  return (
    <div className={`fb-prose ${className}`}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        urlTransform={transformMarkdownUrl}
        components={COMPONENTS}
      >
        {htmlToMarkdown(text)}
      </ReactMarkdown>
    </div>
  );
}
