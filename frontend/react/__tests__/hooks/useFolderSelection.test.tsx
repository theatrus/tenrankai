import { afterEach, describe, expect, it } from 'vitest';
import { act, cleanup, fireEvent, renderHook } from '@testing-library/react';
import { useFolderSelection } from '../../hooks/useFolderSelection';

describe('useFolderSelection', () => {
  afterEach(() => {
    cleanup();
    document.body.innerHTML = '';
  });

  it('selects folders instead of opening them, only in edit mode', () => {
    document.body.innerHTML = '<a class="folder-item" data-folder-path="trips/peru" href="#x">Peru</a>';
    const before = document.body.firstElementChild!.outerHTML;
    const item = document.querySelector('.folder-item')!;
    const { result, rerender } = renderHook(({ active }) => useFolderSelection(active), {
      initialProps: { active: false },
    });
    expect(fireEvent.click(item)).toBe(true);
    expect(result.current.selectedFolders.size).toBe(0);

    rerender({ active: true });
    expect(fireEvent.click(item)).toBe(false);
    expect([...result.current.selectedFolders]).toEqual(['trips/peru']);
    expect(item).toHaveAttribute('aria-checked', 'true');
    fireEvent.keyDown(item, { key: ' ' });
    expect(result.current.selectedFolders.size).toBe(0);

    fireEvent.click(item);
    act(() => result.current.clearFolders());
    rerender({ active: false });
    expect(item.outerHTML).toBe(before);
  });
});
