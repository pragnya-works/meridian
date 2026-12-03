import { Suspense, lazy, useCallback, useEffect, useRef, useState } from 'react';
import { cn } from '@/lib/utils';
import { AgentsSection } from './components/agents';
import { BrandMark, GitHubMark } from './components/brand';
import { FaqList } from './components/faq-list';
import { FeatureGallery, DemoDialog, type DemoSelection } from './components/feed';
import { HalftoneGlobe } from './components/halftone';
import { HowItWorks } from './components/how-it-works';
import { Icon } from './components/icons';
import { ProductHero } from './components/product-hero';
import { ToastProvider } from './components/toast';
import { issuesUrl, licenseUrl, macosDownload, repositoryUrl, setupGuideUrl } from './links';

const DevAgentation = import.meta.env.DEV
  ? lazy(async () => {
      const { Agentation } = await import('agentation');
      return { default: Agentation };
    })
  : null;

const navLinks = [
  { href: '#features', label: 'Features' },
  { href: '#agents', label: 'Agents' },
  { href: '#workflow', label: 'How it works' },
  { href: '#faq', label: 'FAQ' },
  { href: setupGuideUrl, label: 'Setup guide' },
];

function SiteHeader() {
  const [menu, setMenu] = useState(false);
  const navRef = useRef<HTMLElement>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!menu) return;
    navRef.current?.querySelector('a')?.focus({ preventScroll: true });
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      setMenu(false);
      buttonRef.current?.focus();
    };
    const onPointer = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!navRef.current?.contains(target) && !buttonRef.current?.contains(target)) setMenu(false);
    };
    document.addEventListener('keydown', onKey);
    document.addEventListener('pointerdown', onPointer);
    return () => {
      document.removeEventListener('keydown', onKey);
      document.removeEventListener('pointerdown', onPointer);
    };
  }, [menu]);

  return (
    <header className="site-header">
      <div className="shell header-inner">
        <a className="brand" href="#top" aria-label="Meridian, home">
          <BrandMark size={24} />
          <span className="brand-name">Meridian</span>
        </a>
        <nav ref={navRef} id="site-nav" className={cn('primary-nav', menu && 'is-open')} aria-label="Main navigation">
          {navLinks.map((link) => (
            <a key={link.href} href={link.href} onClick={() => setMenu(false)}>{link.label}</a>
          ))}
        </nav>
        <div className="header-actions">
          <a className="icon-button header-github" href={repositoryUrl} aria-label="Private GitHub repository" title="Private GitHub repository"><GitHubMark size={16} /></a>
          <a className="btn btn-primary btn-pill header-download" href={macosDownload} title="Requires GitHub access">Download</a>
          <button
            ref={buttonRef}
            type="button"
            className="icon-button menu-button"
            aria-label="Menu"
            aria-expanded={menu}
            aria-controls="site-nav"
            onClick={() => setMenu((current) => !current)}
          >
            <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
              <path d={menu ? 'M4 4l8 8M12 4l-8 8' : 'M2.5 5.5h11M2.5 10.5h11'} stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
            </svg>
          </button>
        </div>
      </div>
    </header>
  );
}

function Download() {
  return (
    <section className="band" id="download" aria-labelledby="download-title">
      <div className="shell">
        <div className="download-card">
          <div className="download-copy">
            <h2 id="download-title">Get Meridian for macOS.</h2>
            <p>The preview runs on Apple silicon and Intel Macs with macOS 13 or later. Open the DMG, then drag Meridian into Applications.</p>
            <div className="download-actions">
              <a className="btn btn-light" href={macosDownload}><Icon name="download-simple" size={14} />Download .dmg</a>
              <a className="btn btn-dark-outline" href={repositoryUrl}><GitHubMark size={14} />Private GitHub repo</a>
            </div>
            <p className="download-note">Downloads require access to the private GitHub repository. Preview builds aren't notarized by Apple.</p>
          </div>
          <HalftoneGlobe className="download-art" />
        </div>
      </div>
    </section>
  );
}

function SiteFooter() {
  return (
    <footer className="site-footer">
      <div className="shell footer-inner">
        <a className="brand" href="#top" aria-label="Meridian, back to top">
          <BrandMark size={18} />
          <span className="brand-name">Meridian</span>
        </a>
        <p>A local-first workspace for coding agents.</p>
        <nav aria-label="Footer navigation">
          <a href={setupGuideUrl}>Setup guide</a>
          <a href={repositoryUrl}>Private GitHub repo</a>
          <a href={licenseUrl} title="Requires GitHub access">MIT license</a>
        </nav>
        <p className="footer-contact">Questions? <a href={issuesUrl} title="Requires GitHub access">Open an issue<Icon name="arrow-up" size={10} className="icon-ne" /></a></p>
      </div>
    </footer>
  );
}

export function App() {
  const [demo, setDemo] = useState<DemoSelection | null>(null);
  const watchRun = useCallback(() => setDemo({ id: 'run', filter: 'all' }), []);

  return (
    <ToastProvider>
      <a className="skip-link" href="#main">Skip to content</a>
      <SiteHeader />
      <main id="main" tabIndex={-1}>
        <ProductHero onWatch={watchRun} paused={demo !== null} />
        <FeatureGallery onOpen={setDemo} paused={demo !== null} />
        <AgentsSection />
        <HowItWorks />
        <section className="band" id="faq" aria-labelledby="faq-title">
          <div className="shell faq-layout">
            <div className="faq-intro">
              <h2 id="faq-title">Before you install</h2>
              <p>What to know about the preview, the agents it runs and where your data lives.</p>
            </div>
            <FaqList />
          </div>
        </section>
        <Download />
      </main>
      <SiteFooter />
      <DemoDialog selection={demo} onSelect={setDemo} />
      {DevAgentation && (
        <Suspense fallback={null}>
          <DevAgentation appName="Meridian landing" />
        </Suspense>
      )}
    </ToastProvider>
  );
}
