import { renderToString } from 'react-dom/server';
import type { PublicPage } from './seo';
import { App } from './app';
import { ChangelogPage } from './components/changelog-page';
import { SetupGuide } from './components/setup-guide';

export function render(page: PublicPage) {
  if (page === 'setup') return renderToString(<SetupGuide />);
  if (page === 'changelog') return renderToString(<ChangelogPage />);
  return renderToString(<App />);
}
