// Exercise the unmodified web client against the staged Windows executable.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { chromium } from 'playwright-core';

const root = await mkdtemp(join(tmpdir(), 'oss-web-'));
const server = spawn(resolve('dist/oss-manager.exe'), [], {
  cwd: resolve('dist'),
  env: { ...process.env, OSS_ROOT: root, OSS_HOST: '127.0.0.1', OSS_PORT: '0', OSS_IPC_ENABLED: 'false' },
  stdio: ['ignore', 'pipe', 'inherit'],
});
let browser;
try {
  const lines = createInterface({ input: server.stdout });
  const [banner] = await once(lines, 'line', { signal: AbortSignal.timeout(15000) });
  const base = banner.match(/http:\/\/127\.0\.0\.1:\d+/)?.[0];
  assert.ok(base, 'No HTTP address in startup message');
  assert.equal((await (await fetch(base + '/api/system/ping')).json()).ok, true);

  browser = await chromium.launch({ channel: 'chrome', headless: true });
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('response', res => console.log(res.status(), new URL(res.url()).pathname));
  await page.goto(base + '/login');
  await page.getByText(/首次使用.*创建账号/).click();
  const password = randomUUID();
  await page.getByPlaceholder(/^请输入用户名/).fill('browser-test');
  await page.getByPlaceholder('请输入密码', { exact: true }).fill(password);
  await page.getByPlaceholder('请再次输入密码').fill(password);
  await page.getByRole('button', { name: /创\s*建\s*账\s*号/ }).click();
  await page.getByPlaceholder('请输入用户名', { exact: true }).fill('browser-test');
  await page.getByPlaceholder('请输入密码', { exact: true }).fill(password);
  const [profile] = await Promise.all([
    page.waitForResponse(base + '/api/user'),
    page.getByRole('button', { name: /登\s*录/ }).click(),
  ]);
  assert.equal((await profile.json()).data.username, 'browser-test');
  await page.waitForURL('**/file/manage');
  await page.locator('aside').getByText('文件管理', { exact: true }).waitFor();
  assert.deepEqual(errors, []);
} finally {
  await browser?.close();
  if (server.exitCode === null && server.pid) {
    const exit = once(server, 'exit');
    server.kill();
    await exit;
  }
  await rm(root, { recursive: true, force: true, maxRetries: 3 });
}
