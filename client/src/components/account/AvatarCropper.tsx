// Crops a picked image to a square before it becomes the avatar: drag to
// move, wheel/slider/keys to zoom; the circle shows how it will appear.

import { useEffect, useRef, useState, type KeyboardEvent, type PointerEvent, type WheelEvent } from "react";
import { useTranslation } from "react-i18next";

import { Modal } from "../common";
import { clampCrop, MAX_ZOOM, outputSize, sourceRect, zoomAt, type CropState } from "./avatarCrop";

/** Side of the on-screen viewport in CSS pixels. */
const VIEW = 280;

function toBlob(canvas: HTMLCanvasElement, type: string, quality?: number): Promise<Blob | null> {
  return new Promise((resolve) => canvas.toBlob(resolve, type, quality));
}

/** Renders the cropped square (WebP where supported, PNG otherwise). */
async function renderCrop(img: HTMLImageElement, crop: CropState): Promise<Blob> {
  const w = img.naturalWidth;
  const h = img.naturalHeight;
  const { sx, sy, size } = sourceRect(crop, w, h, VIEW);
  const out = outputSize(size);
  const canvas = document.createElement("canvas");
  canvas.width = out;
  canvas.height = out;
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("canvas unavailable");
  ctx.imageSmoothingQuality = "high";
  ctx.drawImage(img, sx, sy, size, size, 0, 0, out, out);
  const webp = await toBlob(canvas, "image/webp", 0.9);
  if (webp && webp.type === "image/webp") return webp;
  const png = await toBlob(canvas, "image/png");
  if (!png) throw new Error("encoding failed");
  return png;
}

export function AvatarCropper({
  file,
  onCancel,
  onSave,
  title,
  saveLabel,
}: {
  file: File;
  /** Defaults to the avatar wording. */
  title?: string;
  saveLabel?: string;
  onCancel: () => void;
  /** Called with the cropped image, or the original file (animated GIFs). */
  onSave: (image: Blob) => void;
}) {
  const { t } = useTranslation();
  const [img, setImg] = useState<HTMLImageElement | null>(null);
  const [url, setUrl] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  const [crop, setCrop] = useState<CropState>({ zoom: 1, x: 0, y: 0 });
  const [saving, setSaving] = useState(false);
  const drag = useRef<{ id: number; x: number; y: number } | null>(null);

  useEffect(() => {
    const objectUrl = URL.createObjectURL(file);
    const image = new Image();
    let cancelled = false;
    image.src = objectUrl;
    image
      .decode()
      .then(() => {
        if (cancelled) return;
        if (!image.naturalWidth || !image.naturalHeight) throw new Error("empty image");
        setUrl(objectUrl);
        setImg(image);
        setCrop({ zoom: 1, x: 0, y: 0 });
      })
      .catch(() => !cancelled && setFailed(true));
    return () => {
      cancelled = true;
      URL.revokeObjectURL(objectUrl);
    };
  }, [file]);

  const w = img?.naturalWidth ?? 1;
  const h = img?.naturalHeight ?? 1;
  const update = (next: CropState) => setCrop(clampCrop(next, w, h, VIEW));
  const zoomTo = (zoom: number, px = 0, py = 0) => setCrop((c) => zoomAt(c, zoom, px, py, w, h, VIEW));

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { id: e.pointerId, x: e.clientX, y: e.clientY };
  };
  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    const dx = e.clientX - d.x;
    const dy = e.clientY - d.y;
    drag.current = { ...d, x: e.clientX, y: e.clientY };
    setCrop((c) => clampCrop({ ...c, x: c.x + dx, y: c.y + dy }, w, h, VIEW));
  };
  const onPointerUp = (e: PointerEvent<HTMLDivElement>) => {
    if (drag.current?.id === e.pointerId) drag.current = null;
  };
  const onWheel = (e: WheelEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const px = e.clientX - rect.left - VIEW / 2;
    const py = e.clientY - rect.top - VIEW / 2;
    zoomTo(crop.zoom * Math.exp(-e.deltaY * 0.0015), px, py);
  };
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const step = e.shiftKey ? 40 : 10;
    const moves: Record<string, [number, number]> = {
      ArrowLeft: [step, 0],
      ArrowRight: [-step, 0],
      ArrowUp: [0, step],
      ArrowDown: [0, -step],
    };
    const move = moves[e.key];
    if (move) {
      const [dx, dy] = move;
      update({ ...crop, x: crop.x + dx, y: crop.y + dy });
    } else if (e.key === "+" || e.key === "=") {
      zoomTo(crop.zoom * 1.1);
    } else if (e.key === "-") {
      zoomTo(crop.zoom / 1.1);
    } else {
      return;
    }
    e.preventDefault();
  };

  // The wheel must not scroll the modal while zooming.
  const viewport = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = viewport.current;
    if (!el) return;
    const stop = (e: globalThis.WheelEvent) => e.preventDefault();
    el.addEventListener("wheel", stop, { passive: false });
    return () => el.removeEventListener("wheel", stop);
  }, [img]);

  const save = async () => {
    if (!img) return;
    setSaving(true);
    try {
      onSave(await renderCrop(img, crop));
    } catch {
      setFailed(true);
      setSaving(false);
    }
  };

  const s = (VIEW / Math.min(w, h)) * crop.zoom;
  const isGif = file.type === "image/gif";

  return (
    <Modal title={title ?? t("account.avatarCropTitle")} onClose={onCancel}>
      <div className="stack avatar-cropper">
        {failed ? (
          <p className="error">{t("account.avatarCropFailed")}</p>
        ) : (
          <>
            <div
              ref={viewport}
              className="crop-viewport"
              style={{ width: VIEW, height: VIEW }}
              tabIndex={0}
              role="img"
              aria-label={t("account.avatarCropArea")}
              onPointerDown={onPointerDown}
              onPointerMove={onPointerMove}
              onPointerUp={onPointerUp}
              onPointerCancel={onPointerUp}
              onWheel={onWheel}
              onKeyDown={onKeyDown}
            >
              {img && url && (
                <img
                  src={url}
                  alt=""
                  draggable={false}
                  style={{
                    width: w * s,
                    height: h * s,
                    transform: `translate(${VIEW / 2 + crop.x - (w * s) / 2}px, ${VIEW / 2 + crop.y - (h * s) / 2}px)`,
                  }}
                />
              )}
              <div className="crop-mask" aria-hidden="true" />
            </div>
            <label className="field-row">
              <span>{t("account.avatarZoom")}</span>
              <input
                type="range"
                min={1}
                max={MAX_ZOOM}
                step={0.01}
                value={crop.zoom}
                disabled={!img}
                onChange={(e) => zoomTo(Number(e.target.value))}
              />
            </label>
            <p className="muted small">{t("account.avatarCropHint")}</p>
            {isGif && <p className="muted small">{t("account.avatarGifHint")}</p>}
          </>
        )}
        <div className="actions">
          {isGif && !failed && (
            <button type="button" className="secondary" disabled={saving} onClick={() => onSave(file)}>
              {t("account.avatarKeepOriginal")}
            </button>
          )}
          <button type="button" className="secondary" onClick={onCancel}>
            {t("common.cancel")}
          </button>
          <button type="button" disabled={!img || failed || saving} onClick={() => void save()}>
            {saveLabel ?? t("account.avatarSave")}
          </button>
        </div>
      </div>
    </Modal>
  );
}
