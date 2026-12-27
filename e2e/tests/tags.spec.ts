import { test, expect } from '@playwright/test';
import { bootstrapSession } from './auth';
import { shot } from './helpers';

test.describe('tags', () => {
  test('a visitor goes from a tag to all images that have it', async ({ page }) => {
    await page.goto('/g/detail/tagged-too/01-alpha.png');
    await expect(page.getByRole('link', { name: 'black & white' })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Edit tags' })).toHaveCount(0);
    await shot(page, 'tags-visitor');

    await page.getByRole('link', { name: 'sea' }).click();
    await expect(page).toHaveURL(/\/g\/_tag\/sea$/);
    await expect(page).toHaveTitle(/^sea - /);
    await expect(page.locator('.image-grid .image-item')).toHaveCount(2);
    await page.waitForLoadState('networkidle');
    await shot(page, 'tags-page');

    await page.goto('/g/_tag/black%20%26%20white');
    await expect(page.locator('.folder-title')).toHaveText('black & white');
    await expect(page.locator('.image-grid .image-item')).toHaveCount(1);
    await page.locator('.image-grid a.image-link').click();
    await expect(page).toHaveURL(/\/g\/detail\/tagged-too\/01-alpha\.png$/);
  });

  test('a new tag has a page as soon as it is saved', async ({ page, context }) => {
    await bootstrapSession(context);
    await page.goto('/g/detail/tagged/02-bravo.png');
    await page.getByRole('button', { name: '+ Add tag' }).click();
    await page.getByPlaceholder('Add a tag...').fill('Dunes');
    await page.getByRole('button', { name: 'Save' }).click();
    await page.getByRole('link', { name: 'dunes' }).click();
    await expect(page.locator('.image-grid .image-item')).toHaveCount(1);
  });
});
