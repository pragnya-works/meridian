import { defineConfig } from '@playwright/test';

const url = 'http://127.0.0.1:4192';

export default defineConfig({
  testDir: './tests',
  use: { baseURL: url, reducedMotion: 'reduce' },
  webServer: {
    command: 'wrangler dev --ip 127.0.0.1 --port 4192 --inspector-port 0 --var MERIDIAN_DOWNLOAD_TOKEN:',
    url,
    reuseExistingServer: false,
  },
});
