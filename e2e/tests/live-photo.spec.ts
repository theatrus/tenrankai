import { test, expect } from '@playwright/test';
import { shot } from './helpers';

test('a Live Photo is one photo, with a button that plays its clip', async ({ page, request }) => {
  test.setTimeout(90_000);
  await page.goto('/v/live');
  await expect(page.locator('.image-item')).toHaveCount(2);
  await expect(page.locator('[data-id="live/beach.png"]')).toBeVisible();
  await expect(page.locator('[data-id="live/beach.mov"]')).toHaveCount(0);

  await expect.poll(async () => {
    const response = await request.get('/api/gallery/video/image/live/beach.png');
    return (await response.json()).image.live_clip?.state;
  }, { timeout: 60_000 }).toBe('ready');

  await page.goto('/v/detail/live/beach.png');
  await expect(page.locator('video')).toHaveCount(0);
  await page.getByRole('button', { name: 'Play Live Photo' }).click();
  const player = page.locator('video');
  await expect(player).toBeVisible();
  await expect.poll(() => player.evaluate((video: HTMLVideoElement) => video.currentTime)).toBeGreaterThan(0);
  await shot(page, 'live-photo');

  await page.getByRole('button', { name: 'Show Photo' }).click();
  await expect(player).toHaveCount(0);
  await expect(page.locator('img[src*="live/beach.png"]').first()).toBeVisible();

  await page.goto('/v/detail/live/other.png');
  await expect(page.locator('img[src*="live/other.png"]').first()).toBeVisible();
  await expect(page.getByRole('button', { name: 'Play Live Photo' })).toHaveCount(0);
});
