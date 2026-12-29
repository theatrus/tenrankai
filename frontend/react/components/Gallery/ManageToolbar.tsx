import React, { useState, useEffect, useMemo, useRef } from 'react';
import { ApiError, errorText, galleryManageApi, FolderInfo } from '../../api/gallery-manage';
import { RenameModal } from './RenameModal';
import { SortOrderControl } from './SortOrderControl';
import type { SortOrder, SortDirection } from '../../types';

// How the API names the root folder, whose path is empty
const ROOT_FOLDER = '_root';
const NO_FOLDERS = new Set<string>();

function countText(images: number, folders: number): string {
  const parts = [];
  if (folders > 0) parts.push(`${folders} folder${folders > 1 ? 's' : ''}`);
  if (images > 0 || folders === 0) parts.push(`${images} image${images === 1 ? '' : 's'}`);
  return parts.join(' and ');
}

function formatFolderHierarchy(folders: FolderInfo[]): { path: string; label: string; imageCount: number }[] {
  const sorted = [...folders].sort((a, b) => a.path.localeCompare(b.path));

  return sorted.map((folder) => {
    if (!folder.path) {
      return { path: '', label: '(root)', imageCount: folder.image_count };
    }

    const segments = folder.path.split('/');
    const depth = segments.length - 1;
    const name = segments[segments.length - 1];
    const indent = depth > 0 ? '\u00A0\u00A0'.repeat(depth) + '└ ' : '';

    return {
      path: folder.path,
      label: `${indent}${name}`,
      imageCount: folder.image_count,
    };
  });
}

interface ManageToolbarProps {
  galleryName: string;
  galleryPath: string;
  selectedImages: Set<string>;
  selectedFolders?: Set<string>;
  onHideSuccess: (hiddenImages: string[]) => void;
  onDeleteSuccess: (deletedPaths: string[]) => void;
  onMoveSuccess: (movedCount: number) => void;
  onCopySuccess: (copiedCount: number) => void;
  onRenameSuccess: () => void;
  onFoldersChanged?: () => void;
  onCancel: () => void;
  sortOrder?: SortOrder;
  sortDirection?: SortDirection;
  images?: { path: string; name: string; thumbnail_url?: string }[];
  onSortChanged?: () => void;
}

export const ManageToolbar: React.FC<ManageToolbarProps> = ({
  galleryName,
  galleryPath,
  selectedImages,
  selectedFolders = NO_FOLDERS,
  onHideSuccess,
  onDeleteSuccess,
  onMoveSuccess,
  onCopySuccess,
  onRenameSuccess,
  onFoldersChanged = () => window.location.reload(),
  onCancel,
  sortOrder,
  sortDirection,
  images: imagesList,
  onSortChanged,
}) => {
  const [isDeleting, setIsDeleting] = useState(false);
  const [isHiding, setIsHiding] = useState(false);
  const [isMoving, setIsMoving] = useState(false);
  const [isCopying, setIsCopying] = useState(false);
  const [showDeleteModal, setShowDeleteModal] = useState(false);
  const [showRenameModal, setShowRenameModal] = useState(false);
  const [showFolderPicker, setShowFolderPicker] = useState<'move' | 'copy' | null>(null);
  const [folders, setFolders] = useState<FolderInfo[]>([]);
  const [selectedFolder, setSelectedFolder] = useState<string>('');
  const [loadingFolders, setLoadingFolders] = useState(false);
  // Whether anything moved while the folder picker was open
  const changed = useRef(false);
  // Folders that more people could see in their new place
  const [toConfirm, setToConfirm] = useState<{ path: string; reason: string }[]>([]);

  const count = selectedImages.size;
  const folderCount = selectedFolders.size;
  const total = count + folderCount;
  const paths = Array.from(selectedImages);

  const hierarchicalFolders = useMemo(
    () => formatFolderHierarchy(folders),
    [folders]
  );

  useEffect(() => {
    if (showFolderPicker && folders.length === 0) {
      setLoadingFolders(true);
      galleryManageApi.listFolders('default', galleryName)
        .then((result) => {
          setFolders(result.folders);
          setLoadingFolders(false);
        })
        .catch((err) => {
          alert(`Failed to load folders: ${err instanceof Error ? err.message : 'Unknown error'}`);
          setShowFolderPicker(null);
          setLoadingFolders(false);
        });
    }
  }, [showFolderPicker, folders.length, galleryName]);

  const handleHide = async (hide: boolean) => {
    setIsHiding(true);
    try {
      const result = await galleryManageApi.hideImages(galleryName, galleryPath, paths, hide);
      if (result.success) {
        onHideSuccess(result.hidden_images);
      }
    } catch (err) {
      alert(`Failed to ${hide ? 'hide' : 'unhide'} images: ${err instanceof Error ? err.message : 'Unknown error'}`);
    } finally {
      setIsHiding(false);
    }
  };

  const handleDelete = async () => {
    setShowDeleteModal(false);
    setIsDeleting(true);
    try {
      const result = await galleryManageApi.deleteImages(galleryName, paths);
      if (result.deleted_count > 0) {
        onDeleteSuccess(paths.filter((_, i) => i < result.deleted_count));
      }
      if (result.errors && result.errors.length > 0) {
        alert('Some images could not be deleted:\n' + result.errors.join('\n'));
      }
    } catch (err) {
      alert(`Failed to delete images: ${err instanceof Error ? err.message : 'Unknown error'}`);
    } finally {
      setIsDeleting(false);
    }
  };

  const closeFolderPicker = () => {
    if (changed.current) {
      onFoldersChanged();
      return;
    }
    setShowFolderPicker(null);
    setSelectedFolder('');
    setToConfirm([]);
  };

  const cannotMoveTo = (path: string) =>
    path === galleryPath ||
    (showFolderPicker === 'move' &&
      Array.from(selectedFolders).some((folder) => path === folder || path.startsWith(`${folder}/`)));

  const moveSelectedImages = async () => {
    const result = await galleryManageApi.moveImages(galleryName, galleryPath, paths, selectedFolder);
    if (result.errors.length > 0) {
      alert('Some images could not be moved:\n' + result.errors.join('\n'));
    }
    return result.moved_count;
  };

  const handleMoveFolders = async () => {
    const confirmed = toConfirm.length > 0;
    const folderPaths = confirmed ? toConfirm.map(({ path }) => path) : Array.from(selectedFolders);
    const waiting: typeof toConfirm = [];
    const errors: string[] = [];
    for (const path of folderPaths) {
      try {
        await galleryManageApi.moveFolder(galleryName, path, selectedFolder, confirmed);
        changed.current = true;
      } catch (err) {
        if (err instanceof ApiError && err.status === 428) {
          waiting.push({ path, reason: errorText(err) });
        } else {
          errors.push(`${path}: ${errorText(err)}`);
        }
      }
    }
    if (count > 0 && !confirmed && (await moveSelectedImages()) > 0) {
      changed.current = true;
    }
    if (errors.length > 0) {
      alert('Some folders could not be moved:\n' + errors.join('\n'));
    }
    if (waiting.length > 0) {
      setToConfirm(waiting);
    } else {
      closeFolderPicker();
    }
  };

  const handleMove = async () => {
    if (!selectedFolder) return;
    setIsMoving(true);
    try {
      if (folderCount > 0) {
        await handleMoveFolders();
        return;
      }
      const movedCount = await moveSelectedImages();
      if (movedCount > 0) {
        onMoveSuccess(movedCount);
      }
      closeFolderPicker();
    } catch (err) {
      alert(`Failed to move images: ${errorText(err)}`);
    } finally {
      setIsMoving(false);
    }
  };

  const handleCopy = async () => {
    if (!selectedFolder) return;
    setIsCopying(true);
    try {
      const result = await galleryManageApi.copyImages(galleryName, galleryPath, paths, selectedFolder);
      if (result.copied_count > 0) {
        onCopySuccess(result.copied_count);
      }
      if (result.errors.length > 0) {
        alert('Some images could not be copied:\n' + result.errors.join('\n'));
      }
      setShowFolderPicker(null);
      setSelectedFolder('');
    } catch (err) {
      alert(`Failed to copy images: ${err instanceof Error ? err.message : 'Unknown error'}`);
    } finally {
      setIsCopying(false);
    }
  };

  const imagesOnly = folderCount > 0 ? 'This works for images only' : undefined;

  return (
    <>
      {sortOrder && sortDirection && imagesList && onSortChanged && (
        <SortOrderControl
          galleryName={galleryName}
          folderPath={galleryPath}
          currentSortOrder={sortOrder}
          currentSortDirection={sortDirection}
          images={imagesList}
          onSortChanged={onSortChanged}
        />
      )}
      <div className="manage-toolbar">
        <span className="manage-count">{total} selected</span>
        <button
          className="btn btn-primary"
          disabled={total === 0 || isMoving}
          onClick={() => setShowFolderPicker('move')}
        >
          Move
        </button>
        <button
          className="btn btn-primary"
          disabled={count === 0 || folderCount > 0 || isCopying}
          title={imagesOnly}
          onClick={() => setShowFolderPicker('copy')}
        >
          Copy
        </button>
        <button
          className="btn btn-primary"
          disabled={total !== 1}
          title={total > 1 ? 'Select one image or folder to rename it' : undefined}
          onClick={() => setShowRenameModal(true)}
        >
          Rename
        </button>
        <button
          className="btn btn-warning"
          disabled={count === 0 || folderCount > 0 || isHiding}
          title={imagesOnly}
          onClick={() => handleHide(true)}
        >
          {isHiding ? 'Hiding...' : 'Hide'}
        </button>
        <button
          className="btn btn-success"
          disabled={count === 0 || folderCount > 0 || isHiding}
          title={imagesOnly}
          onClick={() => handleHide(false)}
        >
          {isHiding ? 'Unhiding...' : 'Unhide'}
        </button>
        <button
          className="btn btn-danger"
          disabled={count === 0 || folderCount > 0 || isDeleting}
          title={imagesOnly}
          onClick={() => setShowDeleteModal(true)}
        >
          {isDeleting ? 'Deleting...' : 'Delete'}
        </button>
        <button className="btn btn-secondary" onClick={onCancel}>
          Cancel
        </button>
      </div>

      {showRenameModal && total === 1 && (
        <RenameModal
          galleryName={galleryName}
          path={folderCount === 1 ? Array.from(selectedFolders)[0] : paths[0]}
          isFolder={folderCount === 1}
          onSuccess={onRenameSuccess}
          onClose={() => setShowRenameModal(false)}
        />
      )}

      {showDeleteModal && (
        <div className="modal-overlay" onClick={() => setShowDeleteModal(false)}>
          <div className="modal-content" onClick={(e) => e.stopPropagation()}>
            <h3>Confirm Deletion</h3>
            <p>Are you sure you want to delete {count} image{count > 1 ? 's' : ''}?</p>
            <p className="warning-text">This action cannot be undone.</p>
            <div className="modal-actions">
              <button className="btn btn-danger" onClick={handleDelete}>
                Delete
              </button>
              <button className="btn btn-secondary" onClick={() => setShowDeleteModal(false)}>
                Cancel
              </button>
            </div>
          </div>
        </div>
      )}

      {showFolderPicker && (
        <div className="modal-overlay" onClick={() => !isMoving && !isCopying && closeFolderPicker()}>
          <div className="modal-content" onClick={(e) => e.stopPropagation()}>
            <h3>{showFolderPicker === 'move' ? 'Move' : 'Copy'} {countText(count, folderCount)}</h3>
            {loadingFolders ? (
              <p>Loading folders...</p>
            ) : (
              <>
                <div className="form-group">
                  <label>Select destination folder:</label>
                  <select
                    className="form-select"
                    value={selectedFolder}
                    onChange={(e) => setSelectedFolder(e.target.value)}
                    disabled={isMoving || isCopying || toConfirm.length > 0}
                    style={{ fontFamily: 'monospace' }}
                  >
                    <option value="">Choose a folder...</option>
                    {hierarchicalFolders.map((f) => (
                      // The current folder is no destination, but the folders below it need their parent
                      <option key={f.path} value={f.path || ROOT_FOLDER} disabled={cannotMoveTo(f.path)}>
                        {f.label} ({f.path === galleryPath ? 'current folder' : `${f.imageCount} images`})
                      </option>
                    ))}
                  </select>
                </div>
                {toConfirm.map(({ path, reason }) => (
                  <p key={path} className="warning-text" role="alert">
                    <strong>{path.split('/').pop()}</strong> has not moved yet. {reason}
                  </p>
                ))}
                {folderCount > 0 && toConfirm.length === 0 && (
                  <p>
                    {isMoving
                      ? 'A large folder can take a few minutes. It goes on if you leave this page.'
                      : 'This changes the address of everything in the folder, so old links will stop working.'}
                  </p>
                )}
                <div className="modal-actions">
                  <button
                    className="btn btn-primary"
                    disabled={!selectedFolder || isMoving || isCopying}
                    onClick={showFolderPicker === 'move' ? handleMove : handleCopy}
                  >
                    {isMoving || isCopying ? 'Processing...' : toConfirm.length > 0 ? 'Move Anyway' : showFolderPicker === 'move' ? 'Move Here' : 'Copy Here'}
                  </button>
                  <button className="btn btn-secondary" onClick={() => !isMoving && !isCopying && closeFolderPicker()}>
                    Cancel
                  </button>
                </div>
              </>
            )}
          </div>
        </div>
      )}
    </>
  );
};
