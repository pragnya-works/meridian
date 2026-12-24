import { useRef, type CSSProperties, type ReactNode } from 'react';
import { BrandMark } from './brand';
import { Icon, type IconName } from './icons';
import { useLive } from './motion';
import { ProviderIcon, providerIcons } from './provider-icon';
import { setupGuideUrl } from '../links';

const moreAgents = [providerIcons.opencode, providerIcons.gemini, providerIcons.goose, providerIcons.kiro];

function Wire({ out = false }: { out?: boolean }) {
  const rows = [20, 72, 124];
  return (
    <div className="how-wire" aria-hidden="true">
      <svg viewBox="0 0 64 144" width="64" height="144">
        {rows.map((y, index) => {
          const d = out ? `M0 72C32 72 32 ${y} 64 ${y}` : `M0 ${y}C32 ${y} 32 72 64 72`;
          return (
            <g key={y}>
              <path className="wire" d={d} />
              <path className="wire-packet" d={d} pathLength={100} style={{ '--packet-delay': `${index * 0.5 + (out ? 1.1 : 0)}s` } as CSSProperties} />
            </g>
          );
        })}
      </svg>
      <span className="how-vwire"><i /></span>
    </div>
  );
}

const cards: { icon: IconName; title: string; body: ReactNode }[] = [
  {
    icon: 'archive',
    title: 'Threads that stay put',
    body: 'Each thread keeps its history in SQLite on the workspace machine. Close the app and open the same thread later.',
  },
  {
    icon: 'globe-simple',
    title: 'One runtime, more than one client',
    body: <>By default, <code>meridian serve</code> listens on 127.0.0.1:7373 and prints an auth token. Set <code>MERIDIAN_AUTH_TOKEN</code> on the client, then run <code>meridian ui --connect ws://127.0.0.1:7373</code>.</>,
  },
  {
    icon: 'terminal',
    title: 'Scriptable over MCP',
    body: <><code>meridian mcp</code> serves stdio clients, also while the app is open. Their threads ask for approval unless you allow more.</>,
  },
];

export function HowItWorks() {
  const ref = useRef<HTMLDivElement>(null);
  const live = useLive(ref);
  return (
    <section className="band" id="workflow" aria-labelledby="workflow-title">
      <div className="shell">
        <div className="band-head">
          <div>
            <p className="section-kicker">Local-first by design</p>
            <h2 id="workflow-title">The runtime lives with your code.</h2>
            <p>Meridian runs agent processes on the workspace machine. The Rust runtime keeps thread history and queued messages in SQLite.</p>
          </div>
          <a className="text-link" href={`${setupGuideUrl}#host`}>Standalone runtime setup<Icon name="caret-right" size={11} /></a>
        </div>
        <div
          ref={ref}
          className="how-diagram"
          data-live={live}
          role="img"
          aria-label="The Meridian runtime runs on the workspace machine in desktop, standalone server or MCP mode. It keeps state in SQLite and runs Codex, Claude Code and other configured agents."
        >
          <div className="how-col" aria-hidden="true">
            <div className="how-node"><BrandMark size={18} /><span><strong>Desktop app</strong><small>Embedded server</small></span></div>
            <div className="how-node"><Icon name="globe-simple" size={15} /><span><strong>Remote client</strong><code>meridian ui --connect</code></span></div>
            <div className="how-node"><Icon name="terminal" size={15} /><span><strong>MCP mode</strong><code>meridian mcp</code></span></div>
          </div>
          <Wire />
          <div className="how-runtime" aria-hidden="true">
            <div className="how-runtime-head">
              <BrandMark size={26} />
              <span><strong>Meridian runtime</strong><small>On the workspace machine</small></span>
            </div>
            <div className="how-runtime-store">
              <span><i />Threads</span>
              <span><i />Outbox</span>
              <span><i />SQLite</span>
            </div>
          </div>
          <Wire out />
          <div className="how-col" aria-hidden="true">
            <div className="how-node"><ProviderIcon src={providerIcons.codex} size={15} /><span><strong>Codex</strong><code>codex app-server</code></span></div>
            <div className="how-node"><ProviderIcon src={providerIcons.claude} size={15} /><span><strong>Claude Code</strong><code>claude-agent-acp</code></span></div>
            <div className="how-node">
              <span className="how-stack">{moreAgents.map((src) => <span key={src}><ProviderIcon src={src} size={10} /></span>)}</span>
              <span><strong>Nine more</strong><small>Over ACP</small></span>
            </div>
          </div>
        </div>
        <ul className="how-cards">
          {cards.map((card) => (
            <li key={card.title} className="how-card">
              <span className="how-card-icon"><Icon name={card.icon} size={15} /></span>
              <h3>{card.title}</h3>
              <p>{card.body}</p>
            </li>
          ))}
        </ul>
      </div>
    </section>
  );
}
