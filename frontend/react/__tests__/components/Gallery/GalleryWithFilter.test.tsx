import { act, cleanup, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { GalleryWithFilter } from '../../../components/Gallery/GalleryWithFilter';
import type { GalleryImage } from '../../../components/Gallery/MasonryGrid';

const photo = (name: string, edited: boolean): GalleryImage => ({
  path: name,
  name,
  gallery_url: `/gallery/image/${name}?size=gallery`,
  dimensions: [300, 200],
  edited,
});

const show = (images: GalleryImage[], editedView: boolean) => {
  const filterMount = document.createElement('div');
  document.body.appendChild(filterMount);
  return render(
    <GalleryWithFilter
      images={images}
      galleryUrl="/gallery"
      filterMount={filterMount}
      galleryName="main"
      galleryPath=""
      hiddenImages={[]}
      isManageMode={false}
      selectedImages={new Set()}
      onToggleSelect={() => {}}
      onHideSuccess={() => {}}
      onDeleteSuccess={() => {}}
      onMoveSuccess={() => {}}
      onCopySuccess={() => {}}
      onRenameSuccess={() => {}}
      onCancelManage={() => {}}
      editedView={editedView}
    />
  );
};

const shown = () => screen.queryAllByRole('img').map(image => image.getAttribute('aria-label'));

describe('The "Edited" view', () => {
  beforeEach(() => window.localStorage.clear());
  afterEach(async () => {
    cleanup();
    await act(() => new Promise(resolve => setTimeout(resolve, 5)));
    document.body.innerHTML = '';
  });

  it('shows only the edited photos, also on the next page', async () => {
    const images = [photo('one.jpg', true), photo('two.jpg', false)];
    show(images, true);
    await waitFor(() => expect(shown()).toHaveLength(2));
    await userEvent.click(await screen.findByRole('button', { name: /Edited 1/ }));
    await waitFor(() => expect(shown()).toEqual(['one.jpg']));

    cleanup();
    show([photo('three.jpg', false)], true);
    expect(await screen.findByText('This folder has no edited photos.')).toBeTruthy();
    expect(shown()).toEqual([]);
  });

  it('stays away from galleries without it', async () => {
    window.localStorage.setItem('gallery-edited-only:main', 'true');
    show([photo('one.jpg', true), photo('two.jpg', false)], false);
    await waitFor(() => expect(shown()).toHaveLength(2));
    expect(screen.queryByRole('button', { name: /Edited/ })).toBeNull();
  });
});
