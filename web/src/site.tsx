import { StrictMode, useEffect, useState, type ComponentType } from 'react';
import { flushSync } from 'react-dom';
import { createRoot, hydrateRoot } from 'react-dom/client';
import { followSavedColorScheme } from './color-scheme';
import { SetupGuide } from './components/setup-guide';
import { changelogUrl, setupGuideUrl } from './links';
import { indexRobots, jsonLdText, pages, siteOrigin, type PublicPage } from './seo';
import '../styles.css';

type View = { page: PublicPage; Component: ComponentType };

const components = new Map<PublicPage, ComponentType>([['setup', SetupGuide]]);
const loading = new Map<PublicPage, Promise<ComponentType>>();

const loaders: Partial<Record<PublicPage, () => Promise<ComponentType>>> = {
  landing: () => import('./app').then(({ App }) => App),
  changelog: () => import('./components/changelog-page').then(({ ChangelogPage }) => ChangelogPage),
};

function loadComponent(page: PublicPage) {
  const loaded = components.get(page);
  if (loaded) return Promise.resolve(loaded);
  const pending = loading.get(page);
  if (pending) return pending;
  const load = loaders[page];
  if (!load) return Promise.resolve(SetupGuide);
  const next = load().then((Component) => {
    components.set(page, Component);
    loading.delete(page);
    return Component;
  }).catch((error: unknown) => {
    loading.delete(page);
    throw error;
  });
  loading.set(page, next);
  return next;
}

/** Keep the head aligned with the tags the build injects from `seo.ts`. */
function applyHead(page: View['page']) {
  const { path, title, description, social } = pages[page];
  const set = (selector: string, value: string, attribute = 'content') => document.head.querySelector(selector)?.setAttribute(attribute, value);
  document.title = title;
  set('link[rel="canonical"]', siteOrigin + path, 'href');
  set('meta[name="description"]', description);
  set('meta[name="robots"]', indexRobots);
  set('meta[property="og:url"]', siteOrigin + path);
  set('meta[property="og:title"]', title);
  set('meta[name="twitter:title"]', title);
  set('meta[property="og:description"]', social);
  set('meta[name="twitter:description"]', social);
  const script = document.getElementById('site-jsonld');
  if (!script) throw new Error('Missing JSON-LD');
  script.textContent = jsonLdText(page);
}

function pageFor(path: string): View['page'] | undefined {
  if (path === '/') return 'landing';
  if (path === setupGuideUrl || path === setupGuideUrl.slice(0, -1)) return 'setup';
  if (path === changelogUrl || path === changelogUrl.slice(0, -1)) return 'changelog';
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
    let request = 0;

    function show(page: PublicPage, Component: ComponentType) {
      current = page;
      applyHead(page);
      flushSync(() => setView({ page, Component }));
    }

    function navigate(page: PublicPage, url: URL, id: number) {
      const render = (Component: ComponentType) => {
        if (id !== request) return;
        history.pushState(null, '', url);
        show(page, Component);
        const anchor = focusPage(url.hash);
        if (anchor) anchor.scrollIntoView();
        else window.scrollTo(0, 0);
      };
      const loaded = components.get(page);
      if (loaded) render(loaded);
      else void loadComponent(page).then(render, () => {
        if (id === request) location.assign(url);
      });
    }

    function onClick(event: MouseEvent) {
      if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
      const url = linkFor(event);
      if (!url) return;
      const page = pageFor(url.pathname);
      if (!page || page === current) return;
      event.preventDefault();
      navigate(page, url, ++request);
    }

    function onPopState() {
      ++request;
      const page = pageFor(location.pathname);
      if (!page || page === current) return;
      const loaded = components.get(page);
      if (loaded) {
        show(page, loaded);
        focusPage(location.hash);
      } else {
        const id = request;
        void loadComponent(page).then((Component) => {
          if (id !== request) return;
          show(page, Component);
          focusPage(location.hash);
        }, () => location.reload());
      }
    }

    function warmPage(event: Event) {
      const url = linkFor(event);
      const page = url ? pageFor(url.pathname) : undefined;
      if (page && page !== current) void loadComponent(page).catch(() => {});
    }

    document.addEventListener('click', onClick);
    document.addEventListener('pointerover', warmPage);
    document.addEventListener('focusin', warmPage);
    window.addEventListener('popstate', onPopState);
    return () => {
      ++request;
      document.removeEventListener('click', onClick);
      document.removeEventListener('pointerover', warmPage);
      document.removeEventListener('focusin', warmPage);
      window.removeEventListener('popstate', onPopState);
    };
  }, [initial]);

  return <view.Component />;
}

export function startSite(initial: View) {
  components.set(initial.page, initial.Component);
  followSavedColorScheme();
  const root = document.getElementById('root')!;
  const app = <StrictMode><Site initial={initial} /></StrictMode>;
  if (root.hasChildNodes()) hydrateRoot(root, app);
  else createRoot(root).render(app);
}
