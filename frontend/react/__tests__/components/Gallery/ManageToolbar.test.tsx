import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, cleanup } from '@testing-library/react';
import { http, HttpResponse } from 'msw';
import { ManageToolbar } from '@components/Gallery/ManageToolbar';
import { server } from '../../mocks/server';

function renderToolbar(
  galleryPath: string,
  selected = ['photo.jpg'],
  onRenameSuccess: () => void = vi.fn(),
  folders: string[] = [],
  onFoldersChanged: () => void = vi.fn()
) {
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
      selectedImages={new Set(selected)}
      selectedFolders={new Set(folders)}
      onFoldersChanged={onFoldersChanged}
      onHideSuccess={vi.fn()}
      onDeleteSuccess={vi.fn()}
      onMoveSuccess={onMoveSuccess}
      onCopySuccess={vi.fn()}
      onRenameSuccess={onRenameSuccess}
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

describe('ManageToolbar rename', () => {
  afterEach(cleanup);

  it('needs exactly one image', () => {
    renderToolbar('trips', ['a.jpg', 'b.jpg']);
    expect(screen.getByRole('button', { name: 'Rename' })).toBeDisabled();
  });

  it.each([
    ['IMG_1_v2.jpg', 'IMG_1', '.jpg'],
    ['clip_v2.mov', 'clip_v2', '.mov'],
  ])('offers the name of %s without version and extension', async (file, name, extension) => {
    let sent: unknown;
    server.use(
      http.get('/api/gallery/main/image/:path', () =>
        HttpResponse.json({
          image: { name: file, media_kind: file.endsWith('.mov') ? 'video' : 'image' },
        })
      ),
      http.post('/_admin/api/galleries/main/images/rename', async ({ request }) => {
        sent = await request.json();
        return HttpResponse.json({ success: true, path: 'x' });
      })
    );
    const onRenameSuccess = vi.fn();
    renderToolbar('trips', ['3f601x'], onRenameSuccess);
    fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
    const input = await screen.findByLabelText('New name');
    expect(input).toHaveValue(name);
    expect(screen.getByText(extension)).toBeInTheDocument();
    const buttons = screen.getAllByRole('button', { name: 'Rename' });
    const confirm = buttons[buttons.length - 1];
    expect(confirm).toBeDisabled();

    fireEvent.change(input, { target: { value: ' Pier ' } });
    fireEvent.click(confirm);
    await waitFor(() => expect(onRenameSuccess).toHaveBeenCalled());
    expect(sent).toEqual({ path: '3f601x', new_name: 'Pier' });
  });

  it('shows why a name is refused', async () => {
    server.use(
      http.get('/api/gallery/main/image/:path', () => HttpResponse.json({ image: { name: 'photo.jpg' } })),
      http.post('/_admin/api/galleries/main/images/rename', () =>
        HttpResponse.json({ error: 'Another image in this folder is called Pier' }, { status: 400 })
      )
    );
    const onRenameSuccess = vi.fn();
    renderToolbar('trips', ['photo.jpg'], onRenameSuccess);
    fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
    const input = await screen.findByLabelText('New name');
    fireEvent.change(input, { target: { value: 'Pier' } });
    fireEvent.submit(input);
    expect(await screen.findByRole('alert')).toHaveTextContent(
      /^Another image in this folder is called Pier$/
    );
    expect(onRenameSuccess).not.toHaveBeenCalled();
  });
});

describe('ManageToolbar folders', () => {
  afterEach(cleanup);

  it('only moves and renames folders, and not into themselves', async () => {
    renderToolbar('', [], vi.fn(), ['trips']);
    for (const name of ['Copy', 'Hide', 'Unhide', 'Delete']) {
      expect(screen.getByRole('button', { name })).toBeDisabled();
    }
    expect(screen.getByRole('button', { name: 'Rename' })).toBeEnabled();
    const { options } = await openPicker(/^move/i);
    expect(options.filter((o) => o.disabled).map((o) => o.value)).toEqual([
      '_root',
      'trips',
      'trips/canada',
    ]);
  });

  it('asks before more people can see a folder', async () => {
    const requests: unknown[] = [];
    server.use(
      http.post('/_admin/api/galleries/main/folders/:path/move', async ({ request, params }) => {
        const body = (await request.json()) as { confirmed: boolean };
        requests.push([params.path, body]);
        return params.path === 'trips/canada' && !body.confirmed
          ? HttpResponse.json({ error: 'More people will be able to see it.' }, { status: 428 })
          : HttpResponse.json({ success: true, new_path: 'x' });
      })
    );
    const onFoldersChanged = vi.fn();
    renderToolbar('trips', [], vi.fn(), ['trips/canada', 'trips/peru'], onFoldersChanged);
    const { select } = await openPicker(/^move/i);
    fireEvent.change(select, { target: { value: 'cars' } });
    fireEvent.click(screen.getByRole('button', { name: 'Move Here' }));

    expect(await screen.findByRole('alert')).toHaveTextContent(
      'canada has not moved yet. More people will be able to see it.'
    );
    expect(onFoldersChanged).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Move Anyway' }));
    await waitFor(() => expect(onFoldersChanged).toHaveBeenCalled());
    const target_folder = 'cars';
    expect(requests).toEqual([
      ['trips/canada', { target_folder, confirmed: false }],
      ['trips/peru', { target_folder, confirmed: false }],
      ['trips/canada', { target_folder, confirmed: true }],
    ]);
  });

  it('renames a folder', async () => {
    let sent: unknown;
    server.use(
      http.post('/_admin/api/galleries/main/folders/:path/rename', async ({ request, params }) => {
        sent = [params.path, await request.json()];
        return HttpResponse.json({ success: true, new_path: 'trips/Kanada' });
      })
    );
    const onRenameSuccess = vi.fn();
    renderToolbar('trips', [], onRenameSuccess, ['trips/canada']);
    fireEvent.click(screen.getByRole('button', { name: 'Rename' }));
    const input = await screen.findByLabelText('New name');
    expect(input).toHaveValue('canada');
    fireEvent.change(input, { target: { value: 'Kanada' } });
    fireEvent.submit(input);
    await waitFor(() => expect(onRenameSuccess).toHaveBeenCalled());
    expect(sent).toEqual(['trips/canada', { new_name: 'Kanada' }]);
  });
});
