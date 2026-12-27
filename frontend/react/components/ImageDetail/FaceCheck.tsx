import React, { useRef, useState } from 'react';
import { facesApi, type FaceBox, type ImageFaces } from '../../api/faces.ts';

export interface FaceEdit extends ImageFaces {
  imagePath: string;
}

interface FaceCheckProps {
  galleryName: string;
  imagePath: string;
  /** Kept by the page, so that it survives a switch to the phone layout */
  edit: FaceEdit | null;
  onEdit: React.Dispatch<React.SetStateAction<FaceEdit | null>>;
}

const MIN_SIDE = 0.005;

const between = (a: { x: number; y: number }, b: { x: number; y: number }): FaceBox => ({
  x: Math.min(a.x, b.x),
  y: Math.min(a.y, b.y),
  width: Math.abs(a.x - b.x),
  height: Math.abs(a.y - b.y),
});

const style = (box: FaceBox): React.CSSProperties => ({
  left: `${box.x * 100}%`,
  top: `${box.y * 100}%`,
  width: `${box.width * 100}%`,
  height: `${box.height * 100}%`,
});

export const FaceCheck: React.FC<FaceCheckProps> = ({ galleryName, imagePath, edit, onEdit }) => {
  const loaded = edit?.imagePath === imagePath ? edit : null;
  const faces = loaded?.faces ?? [];
  const setFaces = (change: (faces: FaceBox[]) => FaceBox[]) =>
    onEdit((current) => current && { ...current, faces: change(current.faces) });
  const [drawing, setDrawing] = useState<FaceBox | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const start = useRef<{ x: number; y: number } | null>(null);

  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await work();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const open = () =>
    run(async () => {
      const found = await facesApi.get(galleryName, imagePath);
      onEdit({ ...found, imagePath });
    });

  const save = (chosen: FaceBox[] | null) =>
    run(async () => {
      if (!loaded) return;
      await facesApi.save(galleryName, imagePath, loaded.sha256, chosen);
      window.location.reload();
    });

  const pointIn = (e: React.PointerEvent<HTMLDivElement>) => {
    const area = e.currentTarget.getBoundingClientRect();
    const fraction = (value: number, from: number, size: number) =>
      Math.max(0, Math.min(1, (value - from) / size));
    return {
      x: fraction(e.clientX, area.left, area.width),
      y: fraction(e.clientY, area.top, area.height),
    };
  };

  const finish = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!start.current) return;
    const box = between(start.current, pointIn(e));
    start.current = null;
    setDrawing(null);
    if (box.width >= MIN_SIDE && box.height >= MIN_SIDE) {
      setFaces((current) => [...current, box]);
    }
  };

  const cancel = () => {
    start.current = null;
    setDrawing(null);
  };

  return (
    <div className="face-check">
      {!loaded ? (
        <button type="button" className="btn btn-secondary" disabled={busy} onClick={open}>
          {busy ? 'Loading…' : 'Show original and check faces'}
        </button>
      ) : (
        <>
          <p>
            Only owners can see this original. Drag over a face to hide it, and click × to show one.{' '}
            {loaded.checked ? 'An owner has checked this image.' : 'Nobody has checked this image yet.'}
          </p>
          <div
            className="face-check-image"
            onPointerDown={(e) => {
              if (busy || e.button !== 0) return;
              e.currentTarget.setPointerCapture?.(e.pointerId);
              start.current = pointIn(e);
            }}
            onPointerMove={(e) => start.current && setDrawing(between(start.current, pointIn(e)))}
            onPointerUp={finish}
            onPointerCancel={cancel}
          >
            <img src={facesApi.uncoveredUrl(galleryName, imagePath)} alt="Original" draggable={false} />
            {faces.map((face, i) => (
              <div key={`${face.x},${face.y},${face.width},${i}`} className="face-check-box" style={style(face)}>
                <button
                  type="button"
                  aria-label={`Show face ${i + 1}`}
                  onPointerDown={(e) => e.stopPropagation()}
                  onClick={() => setFaces((current) => current.filter((_, other) => other !== i))}
                >
                  ×
                </button>
              </div>
            ))}
            {drawing && <div className="face-check-box" style={style(drawing)} />}
          </div>
          <div className="face-check-actions">
            <button type="button" className="btn btn-primary" disabled={busy} onClick={() => save(faces)}>
              Save as checked
            </button>
            {loaded.checked && (
              <button type="button" className="btn btn-secondary" disabled={busy} onClick={() => save(null)}>
                Undo the check
              </button>
            )}
            <button type="button" className="btn btn-secondary" disabled={busy} onClick={() => onEdit(null)}>
              Close
            </button>
          </div>
        </>
      )}
      {error && <p role="alert">{error}</p>}
    </div>
  );
};
