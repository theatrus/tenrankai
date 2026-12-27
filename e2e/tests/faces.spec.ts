import { test, expect, type Page } from '@playwright/test';
import { join } from 'node:path';
import { bootstrapSession } from './auth';
import { SCREENSHOT_DIR, shot } from './helpers';

const IMAGE = '/faces/image/people/face.jpg?size=medium';

/** How many shades are left where the face is: a patch has only one or a few. */
async function shadesInFace(page: Page): Promise<number> {
  return page.evaluate(async (url) => {
    const bitmap = await createImageBitmap(await (await fetch(url, { cache: 'no-store' })).blob());
    const canvas = new OffscreenCanvas(512, 512);
    const context = canvas.getContext('2d')!;
    context.drawImage(bitmap, 0, 0, 512, 512);
    const { data } = context.getImageData(200, 95, 40, 60);
    const shades = new Set<number>();
    for (let i = 0; i < data.length; i += 4) shades.add(data[i] >> 3);
    return shades.size;
  }, IMAGE);
}

test('an owner decides which faces visitors see', async ({ page, context, browser }) => {
  const visitor = await (await browser.newContext()).newPage();
  await visitor.goto('/faces/detail/people/face.jpg');
  await visitor.waitForLoadState('networkidle');
  await expect(visitor.getByRole('button', { name: /check faces/i })).toHaveCount(0);
  expect(await shadesInFace(visitor)).toBeLessThan(4);
  await shot(visitor, 'faces-visitor');

  await bootstrapSession(context);
  await page.goto('/faces/detail/people/face.jpg');
  await page.getByRole('button', { name: /check faces/i }).click();
  await expect(page.getByText('Nobody has checked this image yet.')).toBeVisible();
  const boxes = page.locator('.face-check-box');
  await expect(boxes).not.toHaveCount(0);
  const picture = page.locator('.face-check-image img');
  await expect.poll(() => picture.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0);
  await page.locator('.face-check').screenshot({ path: join(SCREENSHOT_DIR, 'faces-owner.png') });

  while ((await boxes.count()) > 0) {
    await page.getByRole('button', { name: 'Show face 1' }).click();
  }
  const save = page.getByRole('button', { name: 'Save as checked' });
  await Promise.all([page.waitForEvent('load'), save.click()]);
  expect(await shadesInFace(visitor)).toBeGreaterThan(8);

  await page.getByRole('button', { name: /check faces/i }).click();
  await expect(page.getByText('An owner has checked this image.')).toBeVisible();
  await expect(boxes).toHaveCount(0);
  await expect.poll(() => picture.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0);
  await picture.scrollIntoViewIfNeeded();
  const area = (await picture.boundingBox())!;
  const at = (x: number, y: number) => [area.x + x * area.width, area.y + y * area.height] as const;
  await page.mouse.move(...at(0.35, 0.14));
  await page.mouse.down();
  await page.mouse.move(...at(0.45, 0.25));
  await page.mouse.move(...at(0.52, 0.34));
  await page.mouse.up();
  await expect(boxes).toHaveCount(1);
  await Promise.all([page.waitForEvent('load'), save.click()]);
  expect(await shadesInFace(visitor)).toBeLessThan(4);
});

test('an admin sets how one folder treats faces', async ({ page, context, browser }) => {
  // The form of the gallery is behind the one of the folder
  const coverWith = page.getByRole('combobox', { name: /cover with/i }).last();
  // The admin area has a desktop layout
  await page.setViewportSize({ width: 1280, height: 900 });
  await bootstrapSession(context);
  const visitor = await (await browser.newContext()).newPage();
  await visitor.goto('/faces/detail/people/face.jpg');

  const choose = async (choice: string, check?: () => Promise<void>) => {
    await page.goto('/_admin/galleries/without-faces/folders/people');
    const faces = page.getByRole('combobox', { name: 'Faces', exact: true });
    await expect(faces).toBeVisible();
    await check?.();
    await faces.selectOption(choice);
    if (choice === 'hide') {
      await coverWith.selectOption('mosaic');
      await shot(page, 'faces-folder-setting');
    }
    const saved = page.waitForResponse((r) => r.request().method() === 'PUT' && r.url().includes('/folders/'));
    await page.getByRole('button', { name: 'Save', exact: true }).click();
    expect((await saved).ok()).toBe(true);
  };
  const faces = page.getByRole('combobox', { name: 'Faces', exact: true });

  await choose('show', () => expect(faces).toHaveValue(''));
  await expect.poll(() => shadesInFace(visitor)).toBeGreaterThan(8);
  await choose('hide', () => expect(faces).toHaveValue('show'));
  await expect.poll(() => shadesInFace(visitor)).toBeLessThan(9);
  await choose('', async () => {
    await expect(faces).toHaveValue('hide');
    await expect(coverWith).toHaveValue('mosaic');
  });
  await expect.poll(() => shadesInFace(visitor)).toBeLessThan(4);
});
