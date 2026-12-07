import { defineConfig } from '@playwright/test';

const url = 'http://127.0.0.1:4192';

export default defineConfig({
  testDir: './tests',
  use: { baseURL: url, reducedMotion: 'reduce' },
  webServer: {
    command: 'node scripts/test-server.mjs',
    url,
    reuseExistingServer: false,
  },
});
