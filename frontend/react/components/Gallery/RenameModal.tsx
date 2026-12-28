import React, { useEffect, useState } from 'react';
import { galleryManageApi } from '../../api/gallery-manage';
import { ImageDetailApiClient } from '../../api/image-detail';

interface RenameModalProps {
  galleryName: string;
  path: string;
  onSuccess: () => void;
  onClose: () => void;
}

function splitName(filename: string, isVideo: boolean): { name: string; extension: string } {
  const dot = filename.lastIndexOf('.');
  const stem = dot > 0 ? filename.slice(0, dot) : filename;
  return {
    // All versions of an image share its name
    name: isVideo ? stem : stem.replace(/_v\d+$/i, ''),
    extension: filename.slice(stem.length),
  };
}

function errorText(err: unknown): string {
  const message = err instanceof Error ? err.message : 'Unknown error';
  try {
    return JSON.parse(message).error || message;
  } catch {
    return message;
  }
}

export const RenameModal: React.FC<RenameModalProps> = ({ galleryName, path, onSuccess, onClose }) => {
  const [current, setCurrent] = useState<{ name: string; extension: string } | null>(null);
  const [name, setName] = useState('');
  const [error, setError] = useState('');
  const [isRenaming, setIsRenaming] = useState(false);

  // The path in the page can be an ID, so ask for the file's own name
  useEffect(() => {
    let closed = false;
    new ImageDetailApiClient()
      .fetchImageDetail(galleryName, path)
      .then(({ image }) => {
        if (closed) return;
        const parts = splitName(image.name, image.media_kind === 'video');
        setCurrent(parts);
        setName(parts.name);
      })
      .catch((err) => {
        if (!closed) setError(errorText(err));
      });
    return () => {
      closed = true;
    };
  }, [galleryName, path]);

  const newName = name.trim();
  const canRename = current !== null && newName !== '' && newName !== current.name && !isRenaming;

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canRename) return;
    setIsRenaming(true);
    setError('');
    try {
      await galleryManageApi.renameImage(galleryName, path, newName);
      onSuccess();
    } catch (err) {
      setError(errorText(err));
      setIsRenaming(false);
    }
  };

  return (
    <div className="modal-overlay" onClick={() => !isRenaming && onClose()}>
      <form className="modal-content" onClick={(e) => e.stopPropagation()} onSubmit={handleSubmit}>
        <h3>Rename image</h3>
        {current && (
          <div className="form-group">
            <label htmlFor="rename-image">New name</label>
            <div className="rename-field">
              <input
                id="rename-image"
                type="text"
                value={name}
                onChange={(e) => setName(e.target.value)}
                disabled={isRenaming}
                autoFocus
              />
              <span>{current.extension}</span>
            </div>
          </div>
        )}
        {!current && !error && <p>Loading...</p>}
        <p>Links to the image under its old name will stop working.</p>
        {error && <p className="warning-text" role="alert">{error}</p>}
        <div className="modal-actions">
          <button type="submit" className="btn btn-primary" disabled={!canRename}>
            {isRenaming ? 'Renaming...' : 'Rename'}
          </button>
          <button type="button" className="btn btn-secondary" onClick={onClose} disabled={isRenaming}>
            Cancel
          </button>
        </div>
      </form>
    </div>
  );
};
