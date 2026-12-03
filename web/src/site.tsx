import { StrictMode, useEffect, useState } from 'react';
import { flushSync } from 'react-dom';
import { createRoot, hydrateRoot } from 'react-dom/client';
import { SetupGuide } from './components/setup-guide';
import { setupGuideUrl } from './links';
import '../styles.css';

type Landing = typeof import('./app').App;
type View = { page: 'landing'; Landing: Landing } | { page: 'setup' };

const titles = {
  landing: 'Meridian workspace for coding agents',
  setup: 'Meridian setup guide',
};

function pageFor(path: string): View['page'] | undefined {
  if (path === '/') return 'landing';
  if (path === setupGuideUrl || path === setupGuideUrl.slice(0, -1)) return 'setup';
}

function focusPage(hash = '') {
  const anchor = hash ? document.getElementById(hash.slice(1)) : null;
  const target = anchor ?? document.getElementById('main');
  if (target && !target.hasAttribute('tabindex')) target.tabIndex = -1;
  target?.focus({ preventScroll: true });
  return anchor;
}

function linkFor(event: Event) {
  const link = event.target instanceof Element ? event.target.closest('a[href]') : null;
  if (!(link instanceof HTMLAnchorElement) || link.hasAttribute('download') || (link.target && link.target !== '_self')) return;
  return link.origin === location.origin ? new URL(link.href) : undefined;
}

function Site({ initial }: { initial: View }) {
  const [view, setView] = useState(initial);

  useEffect(() => {
    let current = initial.page;
    let landing = initial.page === 'landing' ? initial.Landing : undefined;
    let loading: Promise<Landing> | undefined;
    let request = 0;

    function loadLanding() {
      return loading ??= import('./app').then(({ App }) => {
        landing = App;
        return App;
      }).catch((error: unknown) => {
        loading = undefined;
        throw error;
      });
    }

    function show(next: View) {
      current = next.page;
      document.title = titles[current];
      // Commit the route before scrolling or letting the browser restore history.
      flushSync(() => setView(next));
    }

    function onClick(event: MouseEvent) {
      if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
      const url = linkFor(event);
      if (!url) return;
      const id = ++request;
      const page = pageFor(url.pathname);
      if (!page || page === current) return;
      event.preventDefault();
      const navigate = (next: View) => {
        if (id !== request) return;
        history.pushState(null, '', url);
        show(next);
        const anchor = focusPage(url.hash);
        if (anchor) anchor.scrollIntoView();
        else window.scrollTo(0, 0);
      };

      if (page === 'setup') navigate({ page });
      else if (landing) navigate({ page, Landing: landing });
      else void loadLanding().then(
        (Landing) => navigate({ page, Landing }),
        () => { if (id === request) location.assign(url); },
      );
    }

    function onPopState() {
      ++request;
      const page = pageFor(location.pathname);
      if (!page || page === current) return;
      if (page === 'setup') show({ page });
      else if (landing) show({ page, Landing: landing });
      // Leave scrolling to the browser when walking existing history entries.
      focusPage(location.hash);
    }

    function warmLanding(event: Event) {
      if (current === 'setup' && !landing && linkFor(event)?.pathname === '/') {
        void loadLanding().catch(() => {});
      }
    }

    document.addEventListener('click', onClick);
    document.addEventListener('pointerover', warmLanding);
    document.addEventListener('focusin', warmLanding);
    window.addEventListener('popstate', onPopState);
    return () => {
      ++request;
      document.removeEventListener('click', onClick);
      document.removeEventListener('pointerover', warmLanding);
      document.removeEventListener('focusin', warmLanding);
      window.removeEventListener('popstate', onPopState);
    };
  }, [initial]);

  return view.page === 'setup' ? <SetupGuide /> : <view.Landing />;
}

export function startSite(initial: View) {
  const root = document.getElementById('root')!;
  const app = <StrictMode><Site initial={initial} /></StrictMode>;
  if (root.hasChildNodes()) hydrateRoot(root, app);
  else createRoot(root).render(app);
}
