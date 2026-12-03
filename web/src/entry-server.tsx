import { renderToString } from 'react-dom/server';
import { App } from './app';
import { SetupGuide } from './components/setup-guide';

export function render(page: 'landing' | 'setup') {
  return renderToString(page === 'setup' ? <SetupGuide /> : <App />);
}
