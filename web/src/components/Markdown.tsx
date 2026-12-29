import { useState } from 'react';
import ReactMarkdown, { defaultUrlTransform, type Components } from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { resolveUploadedImageUrl } from '../utils/markdownImages';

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
 */
function MarkdownImage({ src, alt }: { src?: string; alt?: string }) {
  const [loaded, setLoaded] = useState(false);
  const [failed, setFailed] = useState(false);
  if (!src) return null;
  const resolved = resolveUploadedImageUrl(src);
  if (!resolved) return null;
  const isLocalUpload = resolved.startsWith('/api/v1/uploads/');

  if (isLocalUpload) {
    return (
      <a href={resolved} target="_blank" rel="noreferrer">
        {failed ? (
          `查看图片${alt ? `：${alt}` : ''}`
        ) : (
          <img
            src={resolved}
            alt={alt ?? ''}
            loading="lazy"
            onError={() => setFailed(true)}
          />
        )}
      </a>
    );
  }

  return (
    <a href={resolved} target="_blank" rel="noreferrer">
      {!loaded && `查看图片${alt ? `：${alt}` : ''}`}
      <img
        src={resolved}
        alt={alt ?? ''}
        hidden={!loaded}
        referrerPolicy="no-referrer"
        onLoad={() => setLoaded(true)}
      />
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
    <a href={href} target="_blank" rel="noreferrer">
      {children}
    </a>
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
