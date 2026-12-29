import React, { useEffect, useRef, useState, useCallback } from 'react';
import type { VideoInfo } from '../../types';
import { formatVideoDuration } from '../ImageDetail/VideoDisplay';

export type GridMode = 'masonry' | 'square';

export interface GalleryImage {
  media_kind?: 'image' | 'video' | 'directory';
  video?: VideoInfo;
  path: string;
  name: string;
  thumbnail_url?: string;
  gallery_url?: string;
  dimensions?: [number, number];
  is_new?: boolean;
  animation_seconds?: number;
  edited?: boolean;
  is_directory?: boolean;
  folder_item_count?: number;
  capture_date?: string;
  user_metadata?: {
    comments: Array<any>;
    highlighted: boolean;
    pick_status?: 'pick' | 'no_pick' | 'undecided';
    tags: string[];
  };
}

interface MasonryGridProps {
  images: GalleryImage[];
  galleryUrl: string;
  permissions?: any;
  isManageMode?: boolean;
  selectedImages?: Set<string>;
  hiddenImages?: string[];
  onToggleSelect?: (path: string) => void;
  gridMode?: GridMode;
  columnCount?: number;
  maxColumns?: number;
}

interface DisplayDimensions {
  width: number;
  height: number;
}

const showWhenNear = new WeakMap<Element, () => void>();
let nearScreen: IntersectionObserver | undefined;

function onceNearScreen(element: Element, show: () => void) {
  if (typeof IntersectionObserver === 'undefined') {
    show();
    return undefined;
  }
  nearScreen ??= new IntersectionObserver((entries) => {
    for (const { isIntersecting, target } of entries) {
      if (!isIntersecting) continue;
      nearScreen?.unobserve(target);
      showWhenNear.get(target)?.();
    }
  }, { rootMargin: '1000px 0px' });
  showWhenNear.set(element, show);
  nearScreen.observe(element);
  return () => nearScreen?.unobserve(element);
}

interface GridPictureProps {
  name: string;
  imageUrl: string;
  retinaUrl: string;
  style?: React.CSSProperties;
}

const GridPicture: React.FC<GridPictureProps> = ({ name, imageUrl, retinaUrl, style }) => {
  const [isNear, setIsNear] = useState(false);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => ref.current ? onceNearScreen(ref.current, () => setIsNear(true)) : undefined, []);

  return (
    <div
      ref={ref}
      className="gallery-image-container"
      style={{
        ...style,
        backgroundImage: isNear
          ? `image-set(url("${imageUrl}") 1x, url("${retinaUrl}") 2x)`
          : undefined,
      }}
      role="img"
      aria-label={name}
    />
  );
};

export const MasonryGrid: React.FC<MasonryGridProps> = ({
  images,
  galleryUrl,
  permissions,
  isManageMode = false,
  selectedImages = new Set(),
  hiddenImages = [],
  onToggleSelect,
  gridMode = 'masonry',
  columnCount,
  maxColumns,
}) => {
  const [columnWidth, setColumnWidth] = useState(400);
  const [numColumns, setNumColumns] = useState(2);
  const gridRef = useRef<HTMLDivElement>(null);
  const resizeTimeoutRef = useRef<number>(undefined);

  const calculateColumnWidth = useCallback(() => {
    const viewportWidth = window.innerWidth;
    const gap = 24;

    let cols: number;
    if (columnCount !== undefined) {
      cols = Math.max(1, columnCount);
    } else if (viewportWidth <= 480) {
      cols = 1;
    } else if (viewportWidth <= 768) {
      cols = 2;
    } else if (viewportWidth <= 1024) {
      cols = 3;
    } else if (viewportWidth <= 1400) {
      cols = 4;
    } else {
      cols = 5;
    }

    if (maxColumns !== undefined && maxColumns >= 1 && columnCount === undefined) {
      cols = Math.min(cols, maxColumns);
    }

    const el = gridRef.current;
    let availableWidth: number;
    if (el) {
      const style = getComputedStyle(el);
      availableWidth = el.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    } else {
      availableWidth = Math.min(viewportWidth, 1200) - (viewportWidth <= 768 ? 16 : 32);
    }

    const totalGaps = gap * (cols - 1);
    setColumnWidth((availableWidth - totalGaps) / cols);
    setNumColumns(cols);
  }, [columnCount, maxColumns]);

  // Calculate display dimensions for an image
  const calculateDisplayDimensions = (
    originalWidth: number, 
    originalHeight: number, 
    maxWidth: number
  ): DisplayDimensions => {
    if (originalWidth <= maxWidth) {
      return { width: originalWidth, height: originalHeight };
    } else {
      const ratio = maxWidth / originalWidth;
      return { 
        width: maxWidth, 
        height: Math.round(originalHeight * ratio)
      };
    }
  };

  // Setup resize handling
  useEffect(() => {
    calculateColumnWidth();
    
    const isIOS = /iPad|iPhone|iPod/.test(navigator.userAgent);
    const timeout = isIOS ? 300 : 150;
    
    const handleResize = () => {
      clearTimeout(resizeTimeoutRef.current);
      resizeTimeoutRef.current = window.setTimeout(() => {
        calculateColumnWidth();
      }, timeout);
    };

    window.addEventListener('resize', handleResize);
    return () => {
      window.removeEventListener('resize', handleResize);
      clearTimeout(resizeTimeoutRef.current);
    };
  }, [calculateColumnWidth]);


  // Distribute images across columns with proper height tracking
  const distributeImages = useCallback(() => {
    if (gridMode === 'square') {
      return Array(numColumns).fill(null).map(() => [] as GalleryImage[]);
    }

    const columns: Array<{ images: GalleryImage[]; height: number }> =
      Array(numColumns).fill(null).map(() => ({ images: [], height: 0 }));

    images.forEach((image) => {
      // Use default dimensions if not available
      const width = image.dimensions?.[0] || 800;
      const height = image.dimensions?.[1] || 600;
      
      const displayDimensions = calculateDisplayDimensions(width, height, columnWidth);
      
      // Find shortest column
      const shortestColumnIndex = columns.reduce((minIdx, col, idx, arr) => 
        col.height < arr[minIdx].height ? idx : minIdx, 0);
      
      // Add to shortest column
      columns[shortestColumnIndex].images.push(image);
      columns[shortestColumnIndex].height += displayDimensions.height + 24; // gap
    });
    
    return columns.map(col => col.images);
  }, [images, columnWidth, numColumns, gridMode]);


  // Scroll to anchor if present
  useEffect(() => {
    const hash = window.location.hash;
    if (hash) {
      const targetId = hash.slice(1);
      setTimeout(() => {
        const element = document.getElementById(targetId);
        if (element) {
          element.scrollIntoView({ behavior: 'smooth', block: 'center' });
        }
      }, 100);
    }
  }, []);

  const columns = gridMode === 'masonry' ? distributeImages() : [];

  // Function to render metadata badges
  const renderVideoBadge = (image: GalleryImage) => image.media_kind === 'video' ? (
    <span className={`video-badge video-${image.video?.state || 'pending'}`}>
      <span aria-hidden="true">▶</span>{' '}
      {image.video?.state === 'failed' ? 'Unavailable' : image.video?.state !== 'ready' ? 'Preparing…' : formatVideoDuration(image.video.duration_seconds) || 'Video'}
    </span>
  ) : image.animation_seconds ? (
    <span className="video-badge">
      <span aria-hidden="true">▶</span>{' '}
      {formatVideoDuration(Math.max(1, image.animation_seconds))}
    </span>
  ) : null;

  const renderBadges = (image: GalleryImage) => {
    const badges = [];
    
    // Only show metadata if permissions allow
    if (!permissions?.can_read_metadata) {
      return null;
    }
    
    const metadata = image.user_metadata;
    if (!metadata) {
      return null;
    }
    
    // Comment count badge
    if (metadata.comments && metadata.comments.length > 0) {
      badges.push(
        <span key="comments" className="image-badge badge-comments" title={`${metadata.comments.length} comment${metadata.comments.length > 1 ? 's' : ''}`}>
          💬 {metadata.comments.length}
        </span>
      );
    }
    
    // Highlighted/starred badge
    if (metadata.highlighted) {
      badges.push(
        <span key="highlighted" className="image-badge badge-highlighted" title="Highlighted">
          ⭐
        </span>
      );
    }
    
    // Pick status badge
    if (metadata.pick_status) {
      if (metadata.pick_status === 'pick') {
        badges.push(
          <span key="pick" className="image-badge badge-pick" title="Pick">
            ✓
          </span>
        );
      } else if (metadata.pick_status === 'no_pick') {
        badges.push(
          <span key="reject" className="image-badge badge-reject" title="Rejected">
            ✗
          </span>
        );
      } else if (metadata.pick_status === 'undecided') {
        badges.push(
          <span key="undecided" className="image-badge badge-undecided" title="Undecided">
            ?
          </span>
        );
      }
    }
    
    // Tags badge
    if (metadata.tags && metadata.tags.length > 0) {
      badges.push(
        <span key="tags" className="image-badge badge-tags" title={`Tags: ${metadata.tags.join(', ')}`}>
          🏷️ {metadata.tags.length}
        </span>
      );
    }
    
    return badges.length > 0 ? (
      <div className="image-badges">
        {badges}
      </div>
    ) : null;
  };

  const renderImageItem = (image: GalleryImage, isSquare: boolean) => {
    const filename = image.path.split('/').pop() || '';
    const isHidden = hiddenImages.includes(filename);
    const isSelected = selectedImages.has(image.path);

    const handleClick = (e: React.MouseEvent) => {
      if (isManageMode && onToggleSelect) {
        e.preventDefault();
        e.stopPropagation();
        onToggleSelect(image.path);
      }
    };

    const classNames = [
      'image-item',
      image.is_new ? 'is-new' : '',
      isHidden ? 'is-hidden' : '',
      isManageMode ? 'select-mode' : '',
      isSelected ? 'selected' : '',
    ].filter(Boolean).join(' ');

    const imageUrl = isSquare
      ? (image.thumbnail_url || image.gallery_url || '')
      : (image.gallery_url || image.thumbnail_url || '');
    const retinaUrl = imageUrl.replace(
      isSquare ? '?size=thumbnail' : '?size=gallery',
      isSquare ? '?size=thumbnail@2x' : '?size=gallery@2x',
    );

    if (isSquare) {
      return (
        <div
          key={image.path}
          className={classNames}
          id={image.path}
          data-id={image.path}
          onClick={handleClick}
        >
          {isManageMode && (
            <div className="selection-checkbox">
              {isSelected ? '\u2713' : ''}
            </div>
          )}
          <a
            href={`${galleryUrl}/detail/${image.path}`}
            className="image-link"
            onContextMenu={(e) => e.preventDefault()}
            onDragStart={(e) => e.preventDefault()}
            onClick={isManageMode ? (e) => e.preventDefault() : undefined}
          >
            <GridPicture name={image.name} imageUrl={imageUrl} retinaUrl={retinaUrl} />
            {renderBadges(image)}
          </a>
          {renderVideoBadge(image)}
        </div>
      );
    }

    const width = image.dimensions?.[0] || 800;
    const height = image.dimensions?.[1] || 600;
    const displayDimensions = calculateDisplayDimensions(width, height, columnWidth);

    return (
      <div
        key={image.path}
        className={classNames}
        id={image.path}
        data-id={image.path}
        style={{
          width: `${displayDimensions.width}px`,
          height: `${displayDimensions.height}px`,
        }}
        onClick={handleClick}
      >
        {isManageMode && (
          <div className="selection-checkbox">
            {isSelected ? '\u2713' : ''}
          </div>
        )}
        <a
          href={`${galleryUrl}/detail/${image.path}`}
          className="image-link"
          onContextMenu={(e) => e.preventDefault()}
          onDragStart={(e) => e.preventDefault()}
          onClick={isManageMode ? (e) => e.preventDefault() : undefined}
        >
          <GridPicture
            name={image.name}
            imageUrl={imageUrl}
            retinaUrl={retinaUrl}
            style={{
              position: 'absolute',
              top: 0,
              left: 0,
              width: '100%',
              height: '100%',
              backgroundSize: 'cover',
              backgroundPosition: 'center',
              backgroundRepeat: 'no-repeat',
            }}
          />
          {renderBadges(image)}
        </a>
        {renderVideoBadge(image)}
      </div>
    );
  };

  if (gridMode === 'square') {
    return (
      <div
        className="image-grid square-grid"
        ref={gridRef}
        style={{ '--grid-columns': numColumns } as React.CSSProperties}
      >
        {images.map((image) => renderImageItem(image, true))}
      </div>
    );
  }

  return (
    <div className="image-grid" ref={gridRef}>
      {columns.map((column, columnIndex) => (
        <div
          key={columnIndex}
          className="masonry-column"
          data-column={columnIndex}
          style={{ display: columnIndex >= numColumns ? 'none' : 'flex' }}
        >
          {column.map((image) => renderImageItem(image, false))}
        </div>
      ))}
    </div>
  );
};
