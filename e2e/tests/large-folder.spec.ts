import { test, expect } from '@playwright/test';

test('a large folder loads only the images near the screen', async ({ page }) => {
  const requested = new Set<string>();
  page.on('request', (request) => {
    if (request.url().includes('/_image/')) requested.add(request.url());
  });
  const loaded = (name: string) =>
    expect.poll(() => [...requested].some((url) => url.includes(name))).toBe(true);

  await page.goto('/g/large');
  await expect(page.locator('.image-item')).toHaveCount(200);
  await loaded('/100.png/');
  await page.waitForTimeout(500);
  expect(requested.size).toBeLessThan(60);

  await page.locator('.image-item').last().scrollIntoViewIfNeeded();
  await loaded('/299.png/');
  expect(requested.size).toBeLessThan(120);
});
