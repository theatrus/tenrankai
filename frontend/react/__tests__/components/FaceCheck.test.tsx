import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { useState } from 'react';
import { FaceCheck, type FaceEdit } from '@components/ImageDetail/FaceCheck';
import { facesApi } from '../../api/faces';

const face = { x: 0.1, y: 0.1, width: 0.2, height: 0.2 };

function Page({ phone }: { phone: boolean }) {
  const [edit, setEdit] = useState<FaceEdit | null>(null);
  const check = <FaceCheck galleryName="main" imagePath="a b/c.jpg" edit={edit} onEdit={setEdit} />;
  return phone ? <section>{check}</section> : <div>{check}</div>;
}

describe('FaceCheck', () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it('loads the original only when asked, and saves removed and added faces', async () => {
    const get = vi.spyOn(facesApi, 'get').mockResolvedValue({ sha256: 'abc', checked: false, faces: [face] });
    const save = vi.spyOn(facesApi, 'save').mockRejectedValue(new Error('No connection'));
    const { container, rerender } = render(<Page phone={false} />);
    expect(get).not.toHaveBeenCalled();
    expect(container.querySelector('img')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /show original/i }));
    fireEvent.click(await screen.findByRole('button', { name: 'Show face 1' }));
    expect(container.querySelector('img')?.getAttribute('src')).toBe('/api/gallery/main/uncovered/a%20b/c.jpg');

    const area = container.querySelector('.face-check-image') as HTMLElement;
    // The test has no real pointer to capture
    area.setPointerCapture = vi.fn();
    area.getBoundingClientRect = () => ({ left: 100, top: 0, width: 200, height: 100 }) as DOMRect;
    fireEvent.pointerDown(area, { button: 0, clientX: 250, clientY: 75 });
    fireEvent.pointerMove(area, { clientX: 200, clientY: 50 });
    fireEvent.pointerUp(area, { clientX: 200, clientY: 50 });
    rerender(<Page phone />);
    fireEvent.click(screen.getByRole('button', { name: 'Save as checked' }));

    await waitFor(() => expect(screen.getByRole('alert').textContent).toBe('No connection'));
    expect(save).toHaveBeenCalledWith('main', 'a b/c.jpg', 'abc', [{ x: 0.5, y: 0.5, width: 0.25, height: 0.25 }]);
  });
});
