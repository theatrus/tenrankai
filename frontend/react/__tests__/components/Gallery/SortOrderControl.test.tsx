import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, cleanup } from '@testing-library/react';
import { SortOrderControl } from '@components/Gallery/SortOrderControl';
import { galleryManageApi } from '../../../api/gallery-manage';

describe('SortOrderControl', () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it('saves the paths of the images, not their labels, also in a deep folder', async () => {
    const save = vi.spyOn(galleryManageApi, 'updateSortOrder').mockResolvedValue({
      success: true,
      sort_order: 'custom',
      sort_direction: 'asc',
      custom_order: [],
    });
    const { container } = render(
      <SortOrderControl
        galleryName="main"
        folderPath="trips/2026"
        currentSortOrder="capture_time"
        currentSortDirection="asc"
        images={[
          { path: 'trips/2026/1', name: 'Image 1' },
          { path: 'trips/2026/2', name: 'Image 2' },
        ]}
        onSortChanged={vi.fn()}
      />
    );

    fireEvent.change(screen.getAllByRole('combobox')[0], { target: { value: 'custom' } });
    expect(screen.getByText('Image 1')).toBeTruthy();
    const items = container.querySelectorAll('.sort-order-drag-item');
    fireEvent.dragStart(items[0]);
    fireEvent.dragEnter(items[1]);
    fireEvent.dragEnd(items[0]);
    fireEvent.click(screen.getByText('Save Order'));

    await waitFor(() => expect(save).toHaveBeenCalledOnce());
    expect(save.mock.calls[0][2].custom_order_ids).toEqual(['trips/2026/2', 'trips/2026/1']);
  });
});
