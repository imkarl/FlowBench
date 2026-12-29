import { useCallback, useMemo, useRef, useState, type ReactNode } from 'react';
import {
  ImagePreviewContext,
  type ImagePreviewContextValue,
  type PreviewImageItem,
  type RegisteredPreviewImage,
} from './imagePreviewContext';
import { ImagePreviewModal } from './ImagePreviewModal';

function samePreviewImageList(
  a: readonly PreviewImageItem[],
  b: readonly PreviewImageItem[],
): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    if (
      a[i].id !== b[i].id ||
      a[i].src !== b[i].src ||
      a[i].alt !== b[i].alt ||
      a[i].rawSrc !== b[i].rawSrc ||
      a[i].isLocalUpload !== b[i].isLocalUpload
    ) {
      return false;
    }
  }
  return true;
}

/**
 * Collects previewable images within its subtree in DOM reading order and renders
 * a single in-window preview modal supporting left/right switching across them.
 */
export function ImagePreviewProvider({ children }: { children: ReactNode }) {
  const registryRef = useRef<Map<string, RegisteredPreviewImage>>(new Map());
  const orderRef = useRef<Map<string, number>>(new Map());
  const seqRef = useRef(0);
  const activeIdRef = useRef<string | null>(null);
  const lastIndexRef = useRef(0);

  const [images, setImages] = useState<PreviewImageItem[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);

  const snapshotImages = useCallback((): PreviewImageItem[] => {
    const entries = Array.from(registryRef.current.values());
    entries.sort((a, b) => {
      if (a.element && b.element && a.element !== b.element) {
        const pos = a.element.compareDocumentPosition(b.element);
        if (pos & Node.DOCUMENT_POSITION_FOLLOWING) return -1;
        if (pos & Node.DOCUMENT_POSITION_PRECEDING) return 1;
      }
      return (orderRef.current.get(a.id) ?? 0) - (orderRef.current.get(b.id) ?? 0);
    });
    return entries.map(({ id, src, alt, rawSrc, isLocalUpload }) => ({
      id,
      src,
      alt,
      rawSrc,
      isLocalUpload,
    }));
  }, []);

  const syncIfOpen = useCallback(() => {
    if (activeIdRef.current === null) return;
    const next = snapshotImages();
    setImages((prev) => (samePreviewImageList(prev, next) ? prev : next));
    if (next.length === 0) {
      activeIdRef.current = null;
      setActiveId(null);
      return;
    }
    if (!next.some((item) => item.id === activeIdRef.current)) {
      const fallback = next[Math.min(lastIndexRef.current, next.length - 1)];
      activeIdRef.current = fallback.id;
      setActiveId(fallback.id);
    }
  }, [snapshotImages]);

  const registerImage = useCallback(
    (image: RegisteredPreviewImage) => {
      if (!orderRef.current.has(image.id)) {
        seqRef.current += 1;
        orderRef.current.set(image.id, seqRef.current);
      }
      registryRef.current.set(image.id, image);
      syncIfOpen();
    },
    [syncIfOpen],
  );

  const unregisterImage = useCallback(
    (id: string) => {
      registryRef.current.delete(id);
      orderRef.current.delete(id);
      syncIfOpen();
    },
    [syncIfOpen],
  );

  const openImage = useCallback(
    (id: string) => {
      const next = snapshotImages();
      const idx = next.findIndex((item) => item.id === id);
      if (idx === -1) return;
      lastIndexRef.current = idx;
      activeIdRef.current = id;
      setImages((prev) => (samePreviewImageList(prev, next) ? prev : next));
      setActiveId(id);
    },
    [snapshotImages],
  );

  const closePreview = useCallback(() => {
    activeIdRef.current = null;
    setActiveId(null);
  }, []);

  const selectIndex = useCallback(
    (index: number) => {
      if (index < 0 || index >= images.length) return;
      const target = images[index];
      if (!target) return;
      lastIndexRef.current = index;
      activeIdRef.current = target.id;
      setActiveId(target.id);
    },
    [images],
  );

  const contextValue = useMemo<ImagePreviewContextValue>(
    () => ({ registerImage, unregisterImage, openImage }),
    [registerImage, unregisterImage, openImage],
  );

  const activeIndex = activeId ? images.findIndex((item) => item.id === activeId) : -1;
  if (activeIndex >= 0) {
    lastIndexRef.current = activeIndex;
  }

  return (
    <ImagePreviewContext.Provider value={contextValue}>
      {children}
      {activeIndex >= 0 && (
        <ImagePreviewModal
          images={images}
          activeIndex={activeIndex}
          onSelectIndex={selectIndex}
          onClose={closePreview}
        />
      )}
    </ImagePreviewContext.Provider>
  );
}
