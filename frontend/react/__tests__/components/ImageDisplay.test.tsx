import { describe, it, expect, afterEach, beforeEach, vi } from 'vitest';
import { render, cleanup, fireEvent } from '@testing-library/react';
import { ImageDisplay } from '@components/ImageDetail/ImageDisplay';
import { createImageInfo } from '../fixtures';

describe('ImageDisplay zoom circle', () => {
  beforeEach(() => {
    // jsdom looks like a touch device, which has another zoom view
    delete (window as { ontouchstart?: unknown }).ontouchstart;
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
      new DOMRect(100, 50, 600, 400)
    );
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(600);
  });
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it('shows the corner of the image in its middle, uncut', () => {
    const { container } = render(
      <ImageDisplay image={createImageInfo({ dimensions: [3000, 2000] })} galleryName="main" canUseZoom />
    );
    fireEvent.mouseDown(container.querySelector('.image-container')!, { clientX: 700, clientY: 450 });

    const circle = document.querySelector<HTMLElement>('.zoom-overlay')!;
    expect(container).not.toContainElement(circle);
    expect(circle).toHaveStyle({ position: 'fixed', left: '700px', top: '450px' });
    // 600 x 400 at 1.8 times the size, with its far corner at 150, 150
    expect(circle.querySelector('[style*="background-image"]')).toHaveStyle({
      backgroundSize: '1080px 720px',
      backgroundPosition: '-930px -570px',
    });
  });
});
