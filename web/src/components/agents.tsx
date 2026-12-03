import { useEffect, useRef, useState } from 'react';
import { cn } from '@/lib/utils';
import { Icon } from './icons';
import { useLive } from './motion';
import { ProviderIcon, agents, type Agent } from './provider-icon';
import { copyText, useToast } from './toast';
import { setupGuideUrl } from '../links';

const command = 'meridian doctor';
const installed = new Set<string>(['claude', 'codex', 'opencode', 'factory-droid', 'gemini']);

function protocolLabel(agent: Agent) {
  if (agent.protocol === 'CodexAppServer') return 'app-server JSON-RPC';
  return agent.id === 'claude' ? 'Claude Agent ACP bridge' : 'Agent Client Protocol';
}

/** Fields shown in the example `meridian doctor` output. */
const doctorRows = agents.map((agent) => {
  const ok = installed.has(agent.id);
  const directory = agent.id === 'factory-droid' ? '/Users/you/.local/bin' : '/opt/homebrew/bin';
  const status = ok ? `found ${directory}/${agent.bin}` : `not installed; ${agent.hint}`;
  return { id: agent.id, name: agent.name, protocol: agent.protocol, ok, status };
});

const preamble = [
  'meridian doctor',
  '  data dir: /Users/you/.meridian',
  '  provider config: /Users/you/.meridian/providers.json',
  '  replay: available (offline test provider)',
];
const totalRows = preamble.length + doctorRows.length;

function Doctor({ highlight }: { highlight: string | null }) {
  const ref = useRef<HTMLDivElement>(null);
  const live = useLive(ref);
  const [typed, setTyped] = useState(command.length);
  const [shown, setShown] = useState(totalRows);
  const played = useRef(false);

  useEffect(() => {
    if (!live || played.current) return;
    played.current = true;
    setTyped(0);
    setShown(0);
    const timers: number[] = [];
    let at = 200;
    for (let count = 1; count <= command.length; count += 1) timers.push(window.setTimeout(() => setTyped(count), (at += 55)));
    at += 260;
    for (let count = 1; count <= totalRows; count += 1) timers.push(window.setTimeout(() => setShown(count), (at += 65)));
    return () => {
      timers.forEach((timer) => window.clearTimeout(timer));
      setTyped(command.length);
      setShown(totalRows);
    };
  }, [live]);

  const typing = typed < command.length || (shown === 0 && live);
  return (
    <div ref={ref} className="doctor">
      <div className="doctor-bar">
        <span className="doctor-dots" aria-hidden="true"><i /><i /><i /></span>
        <span>Example: meridian doctor</span>
      </div>
      <pre className="doctor-body" aria-label="Example output of meridian doctor">
        <span className="doc-line doc-prompt">
          <span className="doc-ps">~/fieldnotes-api %</span> {command.slice(0, typed)}
          {typing && <i className="doc-caret" />}
        </span>
        {preamble.map((line, index) => (
          <span key={line} className={cn('doc-line', index > 0 && 'doc-muted', index >= shown && 'is-hidden')}>{line}</span>
        ))}
        {doctorRows.map((row, index) => (
          <span
            key={row.id}
            className={cn('doc-line doc-entry', preamble.length + index >= shown && 'is-hidden', row.id === highlight && 'is-hot')}
          >
            <span className={row.ok ? 'doc-ok' : 'doc-miss'}>[{row.ok ? 'ok' : '--'}]</span>
            <span>{row.id}</span>
            <span>{row.name}</span>
            <span>{row.protocol}</span>
            <span className="doc-status">{row.status}</span>
          </span>
        ))}
      </pre>
    </div>
  );
}

function AgentTile({ agent, onHover }: { agent: Agent; onHover: (id: string | null) => void }) {
  const toast = useToast();
  const link = agent.hint.match(/https?:\/\/\S+/)?.[0];
  const isCommand = !agent.hint.startsWith('Install ');
  const copy = async () => {
    const ok = await copyText(agent.hint);
    toast(ok ? `Copied the ${agent.name} install command` : 'Couldn\'t reach the clipboard', ok);
  };
  return (
    <li
      className="agent-tile"
      onMouseEnter={() => onHover(agent.id)}
      onMouseLeave={() => onHover(null)}
      onFocus={() => onHover(agent.id)}
      onBlur={() => onHover(null)}
    >
      <span className="agent-icon"><ProviderIcon src={agent.icon} size={18} /></span>
      <span className="agent-text">
        <strong>{agent.name}</strong>
        <span>{protocolLabel(agent)}</span>
      </span>
      {isCommand ? (
        <button type="button" className="round-button agent-action" aria-label={`Copy the ${agent.name} install command`} title={agent.hint} onClick={copy}>
          <Icon name="copy" size={12} />
        </button>
      ) : (
        <a className="round-button agent-action" href={link} aria-label={`Install ${agent.name}`} title={agent.hint}>
          <Icon name="arrow-up" size={12} className="icon-ne" />
        </a>
      )}
    </li>
  );
}

export function AgentsSection() {
  const [highlight, setHighlight] = useState<string | null>(null);
  return (
    <section className="band" id="agents" aria-labelledby="agents-title">
      <div className="shell">
        <div className="band-head">
          <div>
            <p className="section-kicker">Agent support</p>
            <h2 id="agents-title">Bring the agents you use.</h2>
            <p>Install and sign in to your agent separately. Meridian detects the installed CLIs for these presets and connects to Codex directly or to the others over ACP.</p>
          </div>
          <a className="text-link" href={`${setupGuideUrl}#agents`}>Agent setup guide<Icon name="caret-right" size={11} /></a>
        </div>
        <div className="agents-layout">
          <ul className="agent-grid" aria-label="Agent presets">
            {agents.map((agent) => <AgentTile key={agent.id} agent={agent} onHover={setHighlight} />)}
            <li className="agent-tile is-custom">
              <span className="agent-icon"><Icon name="sliders-horizontal" size={16} /></span>
              <span className="agent-text">
                <strong>Your own model</strong>
                <span>Through OpenCode 2.x</span>
              </span>
              <a className="round-button agent-action" href={`${setupGuideUrl}#models`} aria-label="Read how to add a custom model">
                <Icon name="caret-right" size={12} />
              </a>
            </li>
          </ul>
          <Doctor highlight={highlight} />
        </div>
      </div>
    </section>
  );
}
