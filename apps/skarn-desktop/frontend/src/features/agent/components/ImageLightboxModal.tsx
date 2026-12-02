// Skarn — Studio v3 Image Lightbox Modal
import React, { useEffect, useRef, useState } from 'react';
import { Add, Check, Copy, Image as ImageGlyph, Minus, X } from '../../../components/icons';
import type { MessageImageAttachment } from '../types';

export type ImageLightboxModalProps = {
  image: MessageImageAttachment | null;
  onClose: () => void;
};

const SAFE_IMAGE_DATA_URL_RE =
  /^data:image\/(?:png|jpeg|webp|gif);base64,[A-Za-z0-9+/]+={0,2}$/i;

const ZOOM_STEPS = [0.5, 0.75, 1, 1.25, 1.5, 2, 3, 4] as const;

export function isSafeImageDataUrl(url: string | null | undefined): url is string {
  return typeof url === 'string' && SAFE_IMAGE_DATA_URL_RE.test(url.trim());
}

export function formatImageByteSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  if (bytes >= 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  return `${bytes} B`;
}

async function dataUrlToPngBlob(dataUrl: string, mimeType: string): Promise<Blob> {
  const response = await fetch(dataUrl);
  const rawBlob = await response.blob();
  if (mimeType === 'image/png' || typeof document === 'undefined' || typeof createImageBitmap !== 'function') {
    return rawBlob;
  }
  try {
    const bitmap = await createImageBitmap(rawBlob);
    const canvas = document.createElement('canvas');
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    const ctx = canvas.getContext('2d');
    if (!ctx) return rawBlob;
    ctx.drawImage(bitmap, 0, 0);
    bitmap.close();
    const pngBlob = await new Promise<Blob | null>((resolve) =>
      canvas.toBlob((blob) => resolve(blob), 'image/png'),
    );
    return pngBlob ?? rawBlob;
  } catch {
    return rawBlob;
  }
}

export const ImageLightboxModal: React.FC<ImageLightboxModalProps> = ({ image, onClose }) => {
  const [zoom, setZoom] = useState(1);
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'error'>('idle');
  const [naturalSize, setNaturalSize] = useState<{ width: number; height: number } | null>(null);
  const closeBtnRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    setZoom(1);
    setCopyState('idle');
    setNaturalSize(null);
  }, [image?.id, image?.preview_data_url]);

  useEffect(() => {
    if (!image) return;
    closeBtnRef.current?.focus();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        onClose();
      } else if (event.key === '+' || event.key === '=') {
        event.preventDefault();
        setZoom((current) => {
          const next = ZOOM_STEPS.find((step) => step > current);
          return next ?? ZOOM_STEPS[ZOOM_STEPS.length - 1];
        });
      } else if (event.key === '-') {
        event.preventDefault();
        setZoom((current) => {
          const prev = [...ZOOM_STEPS].reverse().find((step) => step < current);
          return prev ?? ZOOM_STEPS[0];
        });
      } else if (event.key === '0') {
        event.preventDefault();
        setZoom(1);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [image, onClose]);

  if (!image || !isSafeImageDataUrl(image.preview_data_url)) {
    return null;
  }

  const displayName = image.name?.trim() || 'Attached image';
  const width = image.width ?? naturalSize?.width ?? null;
  const height = image.height ?? naturalSize?.height ?? null;
  const dimensionsText = width && height ? `${width}×${height}` : '—';
  const zoomPct = Math.round(zoom * 100);
  const canZoomOut = zoom > ZOOM_STEPS[0];
  const canZoomIn = zoom < ZOOM_STEPS[ZOOM_STEPS.length - 1];

  const handleZoomOut = () => {
    const prev = [...ZOOM_STEPS].reverse().find((step) => step < zoom);
    if (prev !== undefined) setZoom(prev);
  };

  const handleZoomIn = () => {
    const next = ZOOM_STEPS.find((step) => step > zoom);
    if (next !== undefined) setZoom(next);
  };

  const handleResetZoom = () => {
    setZoom(1);
  };

  const handleCopyImage = async () => {
    try {
      if (
        typeof navigator !== 'undefined' &&
        navigator.clipboard?.write &&
        typeof ClipboardItem !== 'undefined'
      ) {
        const blob = await dataUrlToPngBlob(image.preview_data_url, image.mime_type);
        const itemMime = blob.type || 'image/png';
        await navigator.clipboard.write([new ClipboardItem({ [itemMime]: blob })]);
        setCopyState('copied');
        setTimeout(() => setCopyState('idle'), 1800);
        return;
      }
      if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(image.preview_data_url);
        setCopyState('copied');
        setTimeout(() => setCopyState('idle'), 1800);
        return;
      }
      setCopyState('error');
    } catch {
      try {
        if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
          await navigator.clipboard.writeText(image.preview_data_url);
          setCopyState('copied');
          setTimeout(() => setCopyState('idle'), 1800);
          return;
        }
      } catch {
        // Fall through to inline error state
      }
      setCopyState('error');
    }
  };

  return (
    <div
      className="image-lightbox-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={`Image preview: ${displayName}`}
      data-testid="image-lightbox-modal"
      onClick={(event) => {
        if (event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <div className="image-lightbox-card">
        <div className="image-lightbox-header">
          <div className="image-lightbox-title-group">
            <span className="image-lightbox-icon" aria-hidden="true">
              <ImageGlyph size={14} />
            </span>
            <div className="image-lightbox-title-meta">
              <span className="image-lightbox-title" title={displayName}>
                {displayName}
              </span>
              <span className="image-lightbox-meta tabular-nums">
                {dimensionsText} · {image.mime_type} · {formatImageByteSize(image.size_bytes)}
              </span>
            </div>
          </div>

          <div className="image-lightbox-toolbar" role="toolbar" aria-label="Image viewer controls">
            <button
              type="button"
              className="image-lightbox-btn"
              onClick={handleZoomOut}
              disabled={!canZoomOut}
              aria-label="Zoom Out"
              title="Zoom Out (-)"
            >
              <Minus size={12} aria-hidden="true" />
            </button>
            <span className="image-lightbox-zoom-readout tabular-nums" aria-live="polite">
              {zoomPct}%
            </span>
            <button
              type="button"
              className="image-lightbox-btn"
              onClick={handleZoomIn}
              disabled={!canZoomIn}
              aria-label="Zoom In"
              title="Zoom In (+)"
            >
              <Add size={12} aria-hidden="true" />
            </button>
            <button
              type="button"
              className="image-lightbox-btn image-lightbox-btn-text"
              onClick={handleResetZoom}
              disabled={zoom === 1}
              aria-label="Reset (100%)"
              title="Reset zoom to 100% (0)"
            >
              <span>Reset (100%)</span>
            </button>
            <button
              type="button"
              className={`image-lightbox-btn image-lightbox-btn-text ${
                copyState === 'copied' ? 'is-copied' : copyState === 'error' ? 'is-error' : ''
              }`}
              onClick={() => void handleCopyImage()}
              aria-label={copyState === 'copied' ? 'Copied image' : 'Copy image'}
              title="Copy image to clipboard"
            >
              {copyState === 'copied' ? (
                <Check size={12} aria-hidden="true" />
              ) : (
                <Copy size={12} aria-hidden="true" />
              )}
              <span>
                {copyState === 'copied'
                  ? 'Copied'
                  : copyState === 'error'
                  ? 'Copy failed'
                  : 'Copy image'}
              </span>
            </button>
            <button
              ref={closeBtnRef}
              type="button"
              className="image-lightbox-btn image-lightbox-close-btn"
              onClick={onClose}
              aria-label="Close image viewer"
              title="Close (Esc)"
            >
              <X size={14} aria-hidden="true" />
            </button>
          </div>
        </div>

        <div className="image-lightbox-stage">
          <div className="image-lightbox-canvas">
            <img
              className="image-lightbox-img"
              src={image.preview_data_url}
              alt={displayName}
              style={{ transform: `scale(${zoom})` }}
              onLoad={(event) => {
                const target = event.currentTarget;
                if (target.naturalWidth > 0 && target.naturalHeight > 0) {
                  setNaturalSize({ width: target.naturalWidth, height: target.naturalHeight });
                }
              }}
            />
          </div>
        </div>
      </div>
    </div>
  );
};
