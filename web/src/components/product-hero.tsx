import { Icon } from './icons';
import { ProviderIcon, agents, providerIcons } from './provider-icon';
import { ProductFilm } from './product-film';
import { macosDownload } from '../links';

const featuredAgents = [
  ['Codex', providerIcons.codex],
  ['Claude Code', providerIcons.claude],
  ['OpenCode', providerIcons.opencode],
  ['Gemini CLI', providerIcons.gemini],
] as const;

export function ProductHero({ paused }: { paused: boolean }) {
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
        <ProductFilm paused={paused} />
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
