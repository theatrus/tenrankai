import { describe, it, expect, afterEach } from 'vitest';
import { render, screen, cleanup } from '@testing-library/react';
import { AIMetadata } from '@components/ImageDetail/ImageMetadata';
import { createImageInfo, createImageUserMetadata, createRolePermissions } from '../fixtures';

function aiMetadata(can_see_ai_analysis: boolean) {
  const user_metadata = createImageUserMetadata({
    ai_keywords: ['Black & white'],
    ai_analyzed_at: '2026-01-01T00:00:00Z',
  });
  return (
    <AIMetadata
      image={createImageInfo({ user_metadata })}
      permissions={createRolePermissions({ can_see_ai_analysis })}
      galleryUrl="/gallery"
    />
  );
}

describe('AIMetadata', () => {
  afterEach(cleanup);

  it('links each keyword to the page with all its images', () => {
    render(aiMetadata(true));
    expect(screen.getByRole('link', { name: 'Black & white' })).toHaveAttribute(
      'href',
      '/gallery/_tag/Black%20%26%20white'
    );
  });

  it('shows nothing to people who may not see the analysis', () => {
    const { container } = render(aiMetadata(false));
    expect(container).toBeEmptyDOMElement();
  });
});
