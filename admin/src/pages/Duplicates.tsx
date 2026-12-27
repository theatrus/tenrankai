import { useState } from 'react';
import { Link, useParams } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { api, type DuplicateGroup, type DuplicateImage } from '@api/client';

const GROUPS_AT_ONCE = 20;
const MAX_GROUPS = 200;
// Of a fingerprint
const BITS = 256;

function errorMessage(error: unknown): string {
  const message = error instanceof Error ? error.message : String(error);
  try {
    return JSON.parse(message).error ?? message;
  } catch {
    return message;
  }
}

function formatSize(bytes: number): string {
  return bytes >= 1e6 ? `${(bytes / 1e6).toFixed(1)} MB` : `${Math.ceil(bytes / 1e3)} kB`;
}

function hasDetails(image: DuplicateImage): boolean {
  return !!image.caption || image.tags.length > 0 || image.comments > 0;
}

export function Duplicates() {
  const { name = '' } = useParams<{ name: string }>();
  const [limit, setLimit] = useState(GROUPS_AT_ONCE);

  const { data, isLoading, isFetching, error } = useQuery({
    queryKey: ['duplicates', name, limit],
    queryFn: () => api.listDuplicates(name, limit),
    placeholderData: (previous) => previous,
    refetchInterval: (query) => (query.state.data?.looking ? 15000 : false),
  });

  return (
    <div>
      <header className="page-header">
        <div style={{ display: 'flex', alignItems: 'center', gap: '1rem' }}>
          <Link to={`/galleries/${name}`} className="btn btn-secondary">
            Back
          </Link>
          <div>
            <h1 className="page-title">Duplicates in {name}</h1>
            <p className="page-subtitle">Images that look alike: copies, other sizes and light edits</p>
          </div>
        </div>
      </header>

      {error && <div className="error" role="alert">{errorMessage(error)}</div>}
      {isLoading && <div className="loading">Loading...</div>}
      {data && !data.enabled && (
        <div className="card">
          This gallery doesn't look for duplicates. Turn on "Look for duplicates" in{' '}
          <Link to={`/galleries/${name}`}>its settings</Link>.
        </div>
      )}
      {data?.looking && (
        <div className="card" role="status">
          Still looking through the images. More groups can show up here.
        </div>
      )}
      {data?.enabled && !data.looking && data.total === 0 && (
        <div className="card">No duplicates left to look at.</div>
      )}
      {data && data.total > 0 && (
        <p style={{ marginBottom: '1rem' }}>
          {data.total} {data.total === 1 ? 'group' : 'groups'}, across all folders
        </p>
      )}
      {data?.groups.map((group) => (
        <Group
          key={group.images.map((image) => image.path).join('\n')}
          gallery={name}
          group={group}
          maxDifferentBits={data.max_different_bits}
        />
      ))}
      {data && data.groups.length < Math.min(data.total, MAX_GROUPS) && (
        <button
          className="btn btn-secondary"
          disabled={isFetching}
          onClick={() => setLimit((current) => current + GROUPS_AT_ONCE)}
        >
          Show more
        </button>
      )}
    </div>
  );
}

function Group({
  gallery,
  group: { images, different_bits: differentBits },
  maxDifferentBits,
}: {
  gallery: string;
  group: DuplicateGroup;
  maxDifferentBits: number;
}) {
  const queryClient = useQueryClient();
  // The largest comes first. One that looks less like it is only in the group
  // because of another image.
  const [kept, setKept] = useState(
    () =>
      new Set(
        images
          .filter((image, i) => i === 0 || image.keep_because || differentBits[0][i] > maxDifferentBits)
          .map((image) => image.path),
      ),
  );
  const [moveDetails, setMoveDetails] = useState(true);
  const [confirming, setConfirming] = useState(false);

  const reload = () => queryClient.invalidateQueries({ queryKey: ['duplicates', gallery] });
  const keepAll = useMutation({
    mutationFn: () => api.keepAllDuplicates(gallery, images.map((image) => image.path)),
    onSuccess: reload,
  });

  const targetIndex = images.findIndex((image) => kept.has(image.path));
  const target = images[targetIndex];
  const toDelete = images.filter((image) => !kept.has(image.path));
  const detailsToMove = toDelete.some(hasDetails);
  const remove = useMutation({
    mutationFn: (keep: string) =>
      api.deleteDuplicates(gallery, {
        keep,
        delete: toDelete.map((image) => image.path),
        move_details: moveDetails,
      }),
    onSettled: () => setConfirming(false),
    onSuccess: reload,
  });
  // Until the group is gone from the list
  const busy = keepAll.isPending || remove.isPending || keepAll.isSuccess || remove.isSuccess;
  const error = keepAll.error ?? remove.error;

  const toggle = (path: string) => {
    setConfirming(false);
    setKept((current) => {
      const next = new Set(current);
      if (!next.delete(path)) next.add(path);
      return next;
    });
  };

  return (
    <section className="card">
      <div className="duplicate-images">
        {images.map((image, i) => {
          const slash = image.path.lastIndexOf('/');
          const isKept = kept.has(image.path);
          const different = target && i !== targetIndex ? differentBits[targetIndex][i] : null;
          return (
            <div key={image.path} className={`duplicate-image${isKept ? '' : ' duplicate-image-delete'}`}>
              <a href={image.detail_url} target="_blank" rel="noreferrer">
                <img src={image.image_url} alt={image.path} loading="lazy" />
              </a>
              <label>
                <input
                  type="checkbox"
                  checked={isKept}
                  disabled={busy || !!image.keep_because}
                  onChange={() => toggle(image.path)}
                />{' '}
                Keep <strong>{image.path.slice(slash + 1)}</strong>
              </label>
              <dl>
                <dt>Folder</dt>
                <dd>{slash > 0 ? image.path.slice(0, slash) : 'Top'}</dd>
                <dt>Size</dt>
                <dd>
                  {image.width} × {image.height}, {formatSize(image.size)}
                </dd>
                <dt>Taken</dt>
                <dd>
                  {image.capture_date
                    ? new Date(image.capture_date).toLocaleString(undefined, { timeZone: 'UTC' })
                    : 'Unknown'}
                </dd>
                {different !== null && (
                  <>
                    <dt>Likeness</dt>
                    <dd>
                      {Math.floor(100 * (1 - different / BITS))}% to {target.path}
                    </dd>
                  </>
                )}
                {image.has_location && (
                  <>
                    <dt>Location</dt>
                    <dd>Yes</dd>
                  </>
                )}
                {image.caption && (
                  <>
                    <dt>Caption</dt>
                    <dd>{image.caption.length > 200 ? `${image.caption.slice(0, 200)}…` : image.caption}</dd>
                  </>
                )}
                {image.tags.length > 0 && (
                  <>
                    <dt>Tags</dt>
                    <dd>{image.tags.join(', ')}</dd>
                  </>
                )}
                {image.comments > 0 && (
                  <>
                    <dt>Comments</dt>
                    <dd>{image.comments}</dd>
                  </>
                )}
              </dl>
              {different !== null && different > maxDifferentBits && (
                <p className="duplicate-warning">
                  This may be another photo. It's here because it looks like another image in the group.
                </p>
              )}
              {image.keep_because && <small>Can't be deleted here: {image.keep_because}</small>}
            </div>
          );
        })}
      </div>

      {error && (
        <div className="error" role="alert" style={{ marginTop: '1rem' }}>
          {errorMessage(error)}
        </div>
      )}
      {detailsToMove && target && (
        <label style={{ display: 'block', marginTop: '1rem' }}>
          <input
            type="checkbox"
            checked={moveDetails}
            disabled={busy}
            onChange={(e) => setMoveDetails(e.target.checked)}
          />{' '}
          Move captions, tags and comments to {target.path}
        </label>
      )}
      <div className="actions" style={{ marginTop: '1rem', alignItems: 'center', flexWrap: 'wrap' }}>
        {confirming && target ? (
          <>
            <span>
              Delete {toDelete.map((image) => image.path).join(' and ')}? This can't be undone.
            </span>
            <button className="btn btn-danger" disabled={busy} onClick={() => remove.mutate(target.path)}>
              {remove.isPending ? 'Deleting...' : 'Yes, delete'}
            </button>
            <button className="btn btn-secondary" disabled={busy} onClick={() => setConfirming(false)}>
              Cancel
            </button>
          </>
        ) : (
          <>
            <button
              className="btn btn-danger"
              disabled={busy || !target || toDelete.length === 0}
              onClick={() => setConfirming(true)}
            >
              Delete {toDelete.length} {toDelete.length === 1 ? 'image' : 'images'}
            </button>
            <button className="btn btn-secondary" disabled={busy} onClick={() => keepAll.mutate()}>
              Keep all
            </button>
          </>
        )}
      </div>
    </section>
  );
}
