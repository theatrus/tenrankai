import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import { ExportLinks } from '../../components/ImageDetail/ExportLinks';
import { ImageControls } from '../../components/ImageDetail/ImageControls';
import { createImageInfo } from '../fixtures/images';
import type { RolePermissions } from '../../types';

describe('ExportLinks', () => {
  afterEach(cleanup);

  it('links to the edited versions and the original', () => {
    const exports = [{ path: 'exports/a.jpg', folder: 'Exports' }, { path: 'small/a.jpg', folder: 'Small' }];
    const { container } = render(<ExportLinks image={createImageInfo({ exports, shows_export: true })} galleryUrl="/gallery" />);
    expect(container.textContent).toBe('This shows an edited version. Edited versions in Exports, Small');
    expect(screen.getByRole('link', { name: 'Exports' }).getAttribute('href')).toBe('/gallery/detail/exports/a.jpg');

    cleanup();
    render(<ExportLinks image={createImageInfo({ original: { path: 'a.CR2', folder: '' } })} galleryUrl="/gallery" />);
    expect(screen.getByRole('link', { name: 'the gallery' }).getAttribute('href')).toBe('/gallery/detail/a.CR2');
  });

  it('says that edits are approximate', () => {
    render(<ExportLinks image={createImageInfo({ approximate_edits: true })} galleryUrl="/gallery" />);
    expect(screen.getByText(/Colors are approximate/)).toBeTruthy();
  });

  it('keeps the download of the RAW file', () => {
    const image = createImageInfo({
      name: 'a.CR2',
      medium_url: '/gallery/_image/exports/a.jpg/medium',
      shows_export: true,
      raw_files: [{ path: 'a.CR2', format: 'cr2', file_size: 1, download_url: '/gallery/_raw/a.CR2' }],
    });
    render(<ImageControls image={image} permissions={{ can_download_original: true } as RolePermissions} />);
    const edited = screen.getByRole('link', { name: 'Download Edited Version' });
    expect(edited.getAttribute('href')).toBe('/gallery/_image/exports/a.jpg');
    expect(edited.getAttribute('download')).toBe('a.jpg');
    expect(screen.getByRole('link', { name: 'Download RAW' }).getAttribute('href')).toBe('/gallery/_raw/a.CR2');
  });
});
