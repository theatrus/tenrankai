import { Fragment } from 'react';
import type { ImageInfo, LinkedImage } from '../../types/index.ts';

interface ExportLinksProps {
  image: ImageInfo;
  galleryUrl: string;
}

export function ExportLinks({ image, galleryUrl }: ExportLinksProps) {
  const link = ({ path, folder }: LinkedImage) => (
    <a href={`${galleryUrl}/detail/${path}`}>{folder || 'the gallery'}</a>
  );
  const exports = image.exports ?? [];
  if (exports.length === 0 && !image.original && !image.approximate_edits) {
    return null;
  }

  return (
    <div className="export-links">
      {exports.length > 0 && (
        <p>
          {image.shows_export && exports.length === 1
            ? 'This shows the edited version in '
            : `${image.shows_export ? 'This shows an edited version. ' : ''}Edited ${exports.length === 1 ? 'version' : 'versions'} in `}
          {exports.map((linked, index) => (
            <Fragment key={linked.path}>
              {index > 0 && ', '}
              {link(linked)}
            </Fragment>
          ))}
        </p>
      )}
      {image.approximate_edits && (
        <p>This is the camera&rsquo;s preview with the edits from Lightroom applied. Colors are approximate.</p>
      )}
      {image.original && <p>Original in {link(image.original)}</p>}
    </div>
  );
}
