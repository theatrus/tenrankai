import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, cleanup } from '@testing-library/react';
import { http, HttpResponse } from 'msw';
import { ManageToolbar } from '@components/Gallery/ManageToolbar';
import { server } from '../../mocks/server';

function renderToolbar(galleryPath: string) {
  server.use(
    http.get('/_admin/api/sites/:site/galleries/:gallery/folders', () =>
      HttpResponse.json({
        folders: ['', 'cars', 'cars/races', 'trips', 'trips/canada'].map((path) => ({
          path,
          name: path,
          has_custom_permissions: false,
          image_count: 2,
        })),
      })
    )
  );
  const onMoveSuccess = vi.fn();
  render(
    <ManageToolbar
      galleryName="main"
      galleryPath={galleryPath}
      selectedImages={new Set(['photo.jpg'])}
      onHideSuccess={vi.fn()}
      onDeleteSuccess={vi.fn()}
      onMoveSuccess={onMoveSuccess}
      onCopySuccess={vi.fn()}
      onCancel={vi.fn()}
    />
  );
  return onMoveSuccess;
}

async function openPicker(button: RegExp) {
  fireEvent.click(screen.getByRole('button', { name: button }));
  const select = await screen.findByRole('combobox');
  const options = Array.from(select.querySelectorAll('option')).slice(1);
  return { select, options };
}

describe('ManageToolbar folder picker', () => {
  afterEach(cleanup);

  it.each([/^move/i, /^copy/i])('shows the current folder above its subfolders, disabled (%s)', async (button) => {
    renderToolbar('trips');
    const { options } = await openPicker(button);

    expect(options.map((o) => o.textContent?.trim())).toEqual([
      '(root) (2 images)',
      'cars (2 images)',
      '└ races (2 images)',
      'trips (current folder)',
      '└ canada (2 images)',
    ]);
    expect(options.filter((o) => o.disabled).map((o) => o.value)).toEqual(['trips']);
  });

  it('moves to the root folder', async () => {
    let target: unknown;
    server.use(
      http.post('/_admin/api/galleries/:gallery/folders/:path/images/move', async ({ request }) => {
        target = ((await request.json()) as { target_folder: string }).target_folder;
        return HttpResponse.json({ success: true, moved_count: 1, errors: [] });
      })
    );
    const onMoveSuccess = renderToolbar('trips');
    const { select } = await openPicker(/^move/i);
    const confirm = screen.getByRole('button', { name: 'Move Here' });
    expect(confirm).toBeDisabled();

    fireEvent.change(select, { target: { value: '_root' } });
    fireEvent.click(confirm);

    await waitFor(() => expect(onMoveSuccess).toHaveBeenCalledWith(1));
    expect(target).toBe('_root');
  });
});
