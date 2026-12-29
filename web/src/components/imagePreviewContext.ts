import { createContext, useContext } from 'react';

export interface PreviewImageItem {
  id: string;
  src: string;
  alt: string;
  rawSrc?: string;
  isLocalUpload?: boolean;
}

export interface RegisteredPreviewImage extends PreviewImageItem {
  element: HTMLElement | null;
}

export interface ImagePreviewContextValue {
  registerImage: (image: RegisteredPreviewImage) => void;
  unregisterImage: (id: string) => void;
  openImage: (id: string) => void;
}

export const ImagePreviewContext = createContext<ImagePreviewContextValue | null>(null);

export function useImagePreview(): ImagePreviewContextValue | null {
  return useContext(ImagePreviewContext);
}
