import { Button } from '@/components/ui/button';
import { FaqList } from './components/faq-list';
import { WorkspacePreview } from './components/workspace-preview';
import codexIcon from '../assets/providers/codex.svg';
import claudeIcon from '../assets/providers/claude.svg';
import opencodeIcon from '../assets/providers/opencode.svg';
import droidIcon from '../assets/providers/factory-droid.svg';
import geminiIcon from '../assets/providers/gemini.svg';

const repositoryUrl = 'https://github.com/shubho0908/meridian';

export function App() {
  return (
    <>
      <a className="skip-link" href="#main">Skip to content</a>
      <header className="site-header">
        <div className="frame header-inner">
          <a className="brand" href="#top" aria-label="Meridian, home">
            <span className="brand-mark" aria-hidden="true"></span>
            Meridian
          </a>
          <nav className="primary-nav" aria-label="Main navigation">
            <a href="#workspace">Workspace</a>
            <a href="#agents">Agents</a>
            <a href="#workflow">How it works</a>
          </nav>
          <a className="header-link" href={repositoryUrl}>
            GitHub <span aria-hidden="true">↗</span>
          </a>
        </div>
      </header>

      <main id="main" tabIndex={-1}>
        <section className="hero" aria-labelledby="hero-title">
          <div className="frame hero-inner">
            <div className="hero-layout">
              <div className="hero-copy">
                <h1 id="hero-title">One place for <em>your coding agents.</em></h1>
                <p>Run Codex, Claude Code, and OpenCode side by side. Follow each run and pick up the same thread later, on the machine that holds your code.</p>
                <div className="hero-actions">
                  <Button asChild className="button-primary">
                    <a href="#download">
                      Get the macOS preview <span aria-hidden="true">↘</span>
                    </a>
                  </Button>
                </div>
                <p className="availability">Private preview <span aria-hidden="true">·</span> macOS 13+</p>
              </div>

              <WorkspacePreview />
            </div>

            <div className="agents" id="agents">
              <div className="agents-intro">
                <h2>Bring the agents you use.</h2>
                <a href={`${repositoryUrl}#supported-agents-and-connection-mechanisms`}>See all agent presets <span aria-hidden="true">↗</span></a>
              </div>
              <ul className="agent-list" aria-label="Agent presets">
                <li><img src={codexIcon} alt="" width={23} height={23} />Codex</li>
                <li><img src={claudeIcon} alt="" width={23} height={23} />Claude Code</li>
                <li><img src={opencodeIcon} alt="" width={23} height={23} />OpenCode</li>
                <li><img src={droidIcon} alt="" width={23} height={23} />Factory Droid</li>
                <li><img src={geminiIcon} alt="" width={23} height={23} />Gemini CLI</li>
              </ul>
            </div>
          </div>
        </section>

        <section className="workflow paper" id="workflow" aria-labelledby="workflow-title">
          <div className="frame">
            <div className="section-intro">
              <h2 id="workflow-title" className="section-title">Separate threads.<br /><em>Separate checkouts.</em></h2>
              <p>Give each task its own history and, when you need it, its own Git worktree. Switch tasks without disrupting the one already running.</p>
            </div>
            <div className="workflow-grid">
              <article className="workflow-card worktree-card">
                <div className="worktree-visual">
                  <div className="tree-root"><span className="folder-icon" aria-hidden="true"></span><code>fieldnotes-api</code></div>
                  <ul className="tree-branches">
                    <li><code>main</code><span>Original checkout</span></li>
                    <li><code>meridian/&lt;thread-id&gt;</code><span>Isolated worktree</span></li>
                  </ul>
                </div>
                <div className="workflow-copy">
                  <h3>Give a task its own checkout.</h3>
                  <p>Turn on a Git worktree for a thread when you want its edits kept out of your current checkout. Enable checkpoints to review per-turn diffs without touching your normal Git index.</p>
                </div>
              </article>

              <article className="workflow-card run-card">
                <div className="run-visual">
                  <ol className="run-events">
                    <li><i aria-hidden="true"></i><span>Tool call</span><code>cargo test</code></li>
                    <li><i aria-hidden="true"></i><span>Command output</span><code>tests passed</code></li>
                    <li><i aria-hidden="true"></i><span>Follow-up queued</span><code>Update the docs</code></li>
                  </ol>
                </div>
                <div className="workflow-copy">
                  <h3>Follow a run as it happens.</h3>
                  <p>See tool calls and terminal output as they arrive. Answer supported agent questions in the thread, or queue a message to send after the current turn.</p>
                </div>
              </article>
            </div>
          </div>
        </section>

        <section className="architecture" id="architecture" aria-labelledby="architecture-title">
          <div className="frame architecture-layout">
            <div className="architecture-copy">
              <h2 id="architecture-title" className="section-title">The runtime lives <em>with your code.</em></h2>
              <p>Meridian runs agent processes on the workspace machine. Its Rust runtime saves thread state and pending work in SQLite before carrying it out.</p>
              <a className="text-link" href={`${repositoryUrl}#architecture`}>Read the architecture <span aria-hidden="true">↗</span></a>
            </div>
            <div className="runtime-visual" role="img" aria-label="Access the Meridian runtime through the desktop app, WebSocket, or stdio MCP">
              <div className="runtime-clients" aria-hidden="true">
                <span>Desktop app</span>
                <span>WebSocket</span>
                <span>stdio MCP</span>
              </div>
              <div className="runtime-connector" aria-hidden="true"><i></i></div>
              <div className="runtime-host" aria-hidden="true">
                <span className="brand-mark"></span>
                <div><strong>Meridian runtime</strong><span>Workspace machine</span></div>
                <code>SQLite</code>
              </div>
            </div>
          </div>
        </section>

        <section className="faq paper" aria-labelledby="faq-title">
          <div className="frame faq-layout">
            <h2 id="faq-title" className="section-title">Before you install</h2>
            <FaqList />
          </div>
        </section>

        <section className="download" id="download" aria-labelledby="download-title">
          <div className="frame download-layout">
            <div>
              <h2 id="download-title" className="section-title">Get Meridian for macOS.</h2>
              <p>The preview runs on Apple silicon and Intel Macs with macOS 13 or later. Download the DMG from GitHub Releases, then drag Meridian into Applications.</p>
            </div>
            <div className="download-actions">
              <Button asChild className="button-primary">
                <a href={`${repositoryUrl}/releases`}>
                  Open GitHub Releases <span aria-hidden="true">↗</span>
                </a>
              </Button>
              <p>Requires access to the private repository. Preview builds aren’t notarized by Apple.</p>
            </div>
          </div>
        </section>
      </main>

      <footer className="site-footer">
        <div className="frame footer-inner">
          <a className="brand" href="#top" aria-label="Meridian, back to top"><span className="brand-mark" aria-hidden="true"></span>Meridian</a>
          <p>A local-first workspace for coding agents.</p>
          <nav aria-label="Footer navigation">
            <a href={`${repositoryUrl}#readme`}>Docs</a>
            <a href={repositoryUrl}>GitHub <span aria-hidden="true">↗</span></a>
          </nav>
        </div>
      </footer>
    </>
  );
}
