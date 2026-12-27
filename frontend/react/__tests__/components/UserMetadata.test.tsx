import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, cleanup } from '@testing-library/react';
import { http, HttpResponse } from 'msw';
import { UserMetadata } from '@components/ImageDetail/UserMetadata';
import { server } from '../mocks/server';
import { createImageUserMetadata, createRolePermissions } from '../fixtures';

function userMetadata(tags: string[], can_add_tags: boolean, imagePath = 'beach.jpg', onUpdate = vi.fn()) {
  return (
    <UserMetadata
      metadata={createImageUserMetadata({ tags })}
      imagePath={imagePath}
      galleryName="main"
      galleryUrl="/gallery"
      isAuthenticated
      permissions={createRolePermissions({ can_add_tags })}
      onUpdate={onUpdate}
    />
  );
}

function captureTags() {
  const saved: string[][] = [];
  server.use(
    http.put('/api/gallery/:gallery/metadata/:path', async ({ request }) => {
      const { tags } = (await request.json()) as { tags: string[] };
      saved.push(tags);
      return HttpResponse.json({ metadata: createImageUserMetadata({ tags }) });
    })
  );
  return saved;
}

const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const type = (value: string) => fireEvent.change(screen.getByPlaceholderText('Add a tag...'), { target: { value } });

describe('UserMetadata tags', () => {
  afterEach(cleanup);

  it('shows the tags without controls to people who may not change them', () => {
    render(userMetadata(['sea', 'sand'], false));
    expect(screen.getByText('sea')).toBeInTheDocument();
    expect(screen.getByText('sand')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /tag/i })).toBeNull();
  });

  it('links each tag to the page with all its images', () => {
    render(userMetadata(['black & white'], true));
    expect(screen.getByRole('link', { name: 'black & white' })).toHaveAttribute(
      'href',
      '/gallery/_tag/black%20%26%20white'
    );

    click('Edit tags');
    expect(screen.queryByRole('link', { name: 'black & white' })).toBeNull();
  });

  it('shows nothing when there are no tags and none can be added', () => {
    render(userMetadata([], false));
    expect(screen.queryByText('Tags')).toBeNull();
  });

  it('saves removed tags and new ones, also the one still in the input field', async () => {
    const saved = captureTags();
    const onUpdate = vi.fn();
    render(userMetadata(['sea', 'sand'], true, 'beach.jpg', onUpdate));
    expect(screen.queryByRole('button', { name: 'Remove sea tag' })).toBeNull();

    click('Edit tags');
    expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled();
    click('Remove sea tag');
    type('Dunes');
    fireEvent.keyDown(screen.getByPlaceholderText('Add a tag...'), { key: 'Enter' });
    type('Sunny');
    click('Save');

    await waitFor(() => expect(onUpdate).toHaveBeenCalled());
    expect(saved).toEqual([['sand', 'dunes', 'sunny']]);
  });

  it('drops changes on cancel and when moving to another image', () => {
    const { rerender } = render(userMetadata(['sea'], true));
    click('Edit tags');
    click('Remove sea tag');
    click('Cancel');
    expect(screen.getByText('sea')).toBeInTheDocument();

    click('Edit tags');
    type('dunes');
    fireEvent.keyDown(screen.getByPlaceholderText('Add a tag...'), { key: 'Enter' });
    rerender(userMetadata([], true, 'forest.jpg'));
    expect(screen.queryByText('dunes')).toBeNull();
    expect(screen.getByRole('button', { name: '+ Add tag' })).toBeInTheDocument();
  });
});
