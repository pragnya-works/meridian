import { changelogUrl } from '../links';
import { BrandMark, HeaderSource } from './brand';
import { ColorSchemeToggle } from './color-scheme-toggle';
import { HeaderDownload } from './header-download';

export function SetupGuide() {
  return (
    <>
      <a className="skip-link" href="#main">Skip to content</a>
      <header className="site-header">
        <div className="shell guide-shell guide-bar">
          <a className="brand" href="/" aria-label="Meridian, home">
            <BrandMark size={24} />
            <span className="brand-name">Meridian</span>
          </a>
          <div className="header-actions">
            <HeaderSource />
            <ColorSchemeToggle />
            <HeaderDownload />
          </div>
        </div>
      </header>
      <main id="main" className="shell guide-shell" tabIndex={-1}>
        <div className="guide-intro">
          <p className="hero-eyebrow"><i />macOS preview</p>
          <h1>Setup guide</h1>
          <p>Install Meridian, connect an agent, and start your first thread.</p>
        </div>
        <div className="guide-layout">
          <nav className="guide-toc" aria-label="On this page">
            <p>On this page</p>
            <ul>
              <li><a href="#install">Installation</a></li>
              <li><a href="#agents">Agent setup</a></li>
              <li><a href="#models">Custom models</a></li>
              <li><a href="#host">Standalone runtime</a></li>
            </ul>
          </nav>
          <div className="guide-content">
            <section id="install" aria-labelledby="install-heading">
              <h2 id="install-heading">Install Meridian</h2>
              <p>The preview runs on Apple silicon and Intel Macs with macOS 13 or later. You don't need Rust or a separate server to use the desktop app.</p>
              <ol>
                <li>Download the DMG. The same installer runs on Apple Silicon and Intel Macs.</li>
                <li>Open the DMG and drag Meridian into Applications.</li>
              </ol>
              <p>Preview builds aren't notarized by Apple.</p>
              <a className="text-link guide-link" href="/#download">Go to the download</a>
            </section>
            <section id="agents" aria-labelledby="agents-heading">
              <h2 id="agents-heading">Set up an agent</h2>
              <p>Install and sign in to your agent separately. Meridian detects supported local CLIs. Claude Code connects through the Claude Agent ACP bridge.</p>
              <ol>
                <li>Open Meridian and add a project folder.</li>
                <li>Start a thread, select your agent, and send a message.</li>
              </ol>
              <p>If you have the Meridian CLI on your PATH, run <code>meridian doctor</code> to see which agent commands it finds.</p>
              <a className="text-link guide-link" href="/#agents">View the agent presets and install commands</a>
            </section>
            <section id="models" aria-labelledby="models-heading">
              <h2 id="models-heading">Connect a custom model</h2>
              <p>Install OpenCode 2.x on the machine running Meridian. The endpoint must support streaming and tool calls over OpenAI Chat Completions or Anthropic Messages.</p>
              <p>In <strong>Custom models</strong>, choose the API compatibility, enter the endpoint URL and the upstream model ID, then test the connection before saving. The test checks whether the model answers a request.</p>
            </section>
            <section id="host" aria-labelledby="host-heading">
              <h2 id="host-heading">Run Meridian separately from the app</h2>
              <p>For local CLI use, <code>meridian serve</code> listens on <code>127.0.0.1:7373</code> by default and prints an auth token. Set <code>MERIDIAN_AUTH_TOKEN</code> on the client, then connect:</p>
              <pre><code>meridian ui --connect ws://127.0.0.1:7373</code></pre>
              <p><code>meridian mcp</code> serves stdio clients, also while the app is open. Their threads ask for approval by default. Pass <code>--max-access</code> to allow more.</p>
            </section>
          </div>
        </div>
      </main>
    </>
  );
}
