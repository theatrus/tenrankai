import { test, expect } from '@playwright/test';
import { shot } from './helpers';

test('a search in a folder can widen to the gallery and narrow to another folder', async ({ page }) => {
  await page.goto('/g/tagged');
  const box = page.getByRole('searchbox', { name: 'Search this folder' });
  await box.fill('alpha');
  await box.press('Enter');

  await expect(page).toHaveURL(/\/g\/_search\?q=alpha&in=tagged$/);
  await expect(page.locator('.folder-description')).toHaveText('1 match in this folder');
  await expect(page.locator('.image-grid .image-item')).toHaveCount(1);
  await expect(box).toHaveValue('alpha');
  await shot(page, 'search-folder');

  await page.getByRole('link', { name: /^Whole gallery \d+$/ }).click();
  await expect(page).toHaveURL(/\/g\/_search\?q=alpha$/);
  await expect(page.locator('.folder-description')).toHaveText(/^\s*\d+ matches\s*$/);
  await expect(page.getByRole('searchbox', { name: 'Search this gallery' })).toHaveValue('alpha');
  await page.waitForLoadState('networkidle');
  await shot(page, 'search-gallery');

  await page.getByRole('link', { name: 'Display checks 1' }).click();
  await expect(page.locator('.folder-description')).toHaveText('1 match in this folder');
  await page.locator('.gallery-nav').getByRole('link', { name: 'Display checks' }).click();
  await expect(page).toHaveURL(/\/g\/display$/);

  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/g/_search?q=alpha');
  await shot(page, 'search-phone');
});
