import { useSyncExternalStore } from 'react';

export type ColorScheme = 'light' | 'dark';

const storageKey = 'meridian-color-scheme';
const darkQuery = '(prefers-color-scheme: dark)';

export const themeColors: Record<ColorScheme, string> = { light: '#ffffff', dark: '#0e0f11' };

export const colorSchemeScript = `try{var c=localStorage.getItem(${JSON.stringify(storageKey)});if(c==="light"||c==="dark"){document.documentElement.dataset.colorScheme=c;document.querySelector('meta[name="color-scheme"]').content=c;document.querySelectorAll('meta[name="theme-color"]').forEach(function(m){m.content=${JSON.stringify(themeColors)}[c]})}}catch(e){}`;

export const colorSchemeHead = [
  '<meta name="color-scheme" content="light dark">',
  `<meta name="theme-color" content="${themeColors.light}" media="(prefers-color-scheme: light)">`,
  `<meta name="theme-color" content="${themeColors.dark}" media="${darkQuery}">`,
  `<script>${colorSchemeScript}</script>`,
].join('\n  ');

function savedScheme(): ColorScheme | null {
  try {
    const saved = localStorage.getItem(storageKey);
    return saved === 'light' || saved === 'dark' ? saved : null;
  } catch {
    return null;
  }
}

function systemScheme(): ColorScheme {
  return matchMedia(darkQuery).matches ? 'dark' : 'light';
}

function currentScheme(): ColorScheme {
  const chosen = document.documentElement.dataset.colorScheme;
  return chosen === 'light' || chosen === 'dark' ? chosen : systemScheme();
}

function apply(choice: ColorScheme | null) {
  const pause = document.createElement('style');
  pause.textContent = '*,*::before,*::after{transition:none!important}';
  document.head.append(pause);
  const root = document.documentElement;
  if (choice) root.dataset.colorScheme = choice;
  else delete root.dataset.colorScheme;
  document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]')!.content = choice ?? 'light dark';
  for (const meta of document.querySelectorAll<HTMLMetaElement>('meta[name="theme-color"]')) {
    meta.content = themeColors[choice ?? (meta.media === darkQuery ? 'dark' : 'light')];
  }
  void getComputedStyle(root).color;
  pause.remove();
}

export function setColorScheme(scheme: ColorScheme) {
  const choice = scheme === systemScheme() ? null : scheme;
  try {
    if (choice) localStorage.setItem(storageKey, choice);
    else localStorage.removeItem(storageKey);
  } catch {
  }
  apply(choice);
}

export function followSavedColorScheme() {
  window.addEventListener('storage', (event) => {
    if (event.key === storageKey || event.key === null) apply(savedScheme());
  });
}

function subscribe(notify: () => void) {
  const query = matchMedia(darkQuery);
  const observer = new MutationObserver(notify);
  observer.observe(document.documentElement, { attributeFilter: ['data-color-scheme'] });
  query.addEventListener('change', notify);
  return () => {
    observer.disconnect();
    query.removeEventListener('change', notify);
  };
}

export function useColorScheme() {
  return useSyncExternalStore<ColorScheme>(subscribe, currentScheme, () => 'light');
}
