import { defineConfig } from '@playwright/test';

const url = 'http://127.0.0.1:4192';

export default defineConfig({
  testDir: './tests',
  use: { baseURL: url, reducedMotion: 'reduce' },
  webServer: {
    command: 'pnpm exec wrangler dev --ip 127.0.0.1 --port 4192 --inspector-port 0',
    url,
    reuseExistingServer: false,
  },
});
