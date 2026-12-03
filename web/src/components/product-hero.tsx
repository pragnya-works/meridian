import { useRef } from 'react';
import { BrandMark } from './brand';
import { Icon } from './icons';
import { useLive } from './motion';
import { ProviderIcon, agents, providerIcons } from './provider-icon';
import { LiveRunShot } from './shots';
import { macosDownload } from '../links';

const featuredAgents = [
  ['Codex', providerIcons.codex],
  ['Claude Code', providerIcons.claude],
  ['OpenCode', providerIcons.opencode],
  ['Gemini CLI', providerIcons.gemini],
] as const;

function WorkspacePreview({ onWatch, paused }: { onWatch: () => void; paused: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  const live = useLive(ref) && !paused;

  return (
    <figure className="product-showcase" id="product-preview">
      <div className="product-stage">
        <div ref={ref} className="workspace" data-tone="dark" aria-hidden="true">
          <div className="workspace-bar">
            <span className="workspace-dots"><i /><i /><i /></span>
            <span>Meridian</span>
            <span className="workspace-branch"><Icon name="git-branch" size={12} />main</span>
          </div>
          <div className="workspace-body">
            <div className="workspace-sidebar">
              <span className="workspace-new"><Icon name="note-pencil" size={14} />New thread</span>
              <span className="workspace-label">Projects</span>
              <span className="workspace-project"><Icon name="folder-simple" size={14} />fieldnotes-api</span>
              <ul className="workspace-threads">
                <li className="is-current"><i />Add request IDs</li>
                <li>Review cache strategy</li>
                <li>Update release notes</li>
              </ul>
              <span className="workspace-connection"><i />Connected</span>
            </div>
            <div className="workspace-thread">
              <div className="workspace-thread-head">
                <strong>Add request IDs</strong>
                <span><ProviderIcon src={providerIcons.codex} size={15} />Codex</span>
              </div>
              <div className="workspace-content" data-live={live}>
                <LiveRunShot live={live} steady />
                <div className="g-composer workspace-composer">
                  <div className="g-placeholder">Send a follow-up</div>
                  <div className="g-composer-bar">
                    <span className="g-pick"><ProviderIcon src={providerIcons.codex} size={12} />Codex</span>
                    <span className="g-pick"><Icon name="shield" size={12} />Auto</span>
                    <span className="g-pick"><Icon name="git-branch" size={12} />Worktree</span>
                    <span className="g-send"><Icon name="stack-plus" size={13} /></span>
                  </div>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
      <figcaption className="product-caption">
        <span><BrandMark size={16} />Workspace demo<span className="caption-detail">, Codex run</span></span>
        <button type="button" className="text-link" aria-haspopup="dialog" onClick={(event) => {
          event.currentTarget.focus({ preventScroll: true });
          onWatch();
        }}>
          Watch a run<Icon name="caret-right" size={12} />
        </button>
      </figcaption>
    </figure>
  );
}

export function ProductHero({ onWatch, paused }: { onWatch: () => void; paused: boolean }) {
  return (
    <section className="product-hero" aria-labelledby="hero-title">
      <div className="shell">
        <div className="hero-copy">
          <p className="hero-eyebrow"><i />Private preview for macOS</p>
          <h1 id="hero-title">One place for <span>your coding agents.</span></h1>
          <p className="hero-description">Run your coding agents side by side and pick up threads later. Meridian saves thread history on the machine that hosts your code.</p>
          <div className="hero-actions">
            <a className="btn btn-primary" href={macosDownload}>
              <Icon name="download-simple" size={16} />Download for macOS
            </a>
            <a className="btn btn-outline" href="#product-preview">See the workspace<Icon name="caret-down" size={12} /></a>
          </div>
          <p className="hero-meta">macOS 13 or later. Download requires GitHub access.</p>
        </div>
        <WorkspacePreview onWatch={onWatch} paused={paused} />
        <div className="hero-agents">
          <p>Built-in agent presets</p>
          <ul aria-label="Featured agents">
            {featuredAgents.map(([name, icon]) => (
              <li key={name}><ProviderIcon src={icon} size={21} />{name}</li>
            ))}
          </ul>
          <a className="text-link" href="#agents">All {agents.length} presets<Icon name="caret-right" size={11} /></a>
        </div>
      </div>
    </section>
  );
}
