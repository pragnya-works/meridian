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

/**
 * Rows exactly as `meridian doctor` prints them in crates/meridian-cli:
 * `  [{mark}] {id:<10} {name:<14} {protocol:<16} {status}`.
 */
const doctorRows = agents.map((agent) => {
  const ok = installed.has(agent.id);
  const directory = agent.id === 'factory-droid' ? '/Users/you/.local/bin' : '/opt/homebrew/bin';
  const status = ok ? `found ${directory}/${agent.bin}` : `not installed; ${agent.hint}`;
  const columns = `${agent.id.padEnd(10)} ${agent.name.padEnd(14)} ${agent.protocol.padEnd(16)} `;
  return { id: agent.id, ok, columns, status };
});

const preamble = [
  'meridian doctor',
  '  data dir: /Users/you/.meridian',
  '  provider config: /Users/you/.meridian/providers.json',
  '  replay: available (offline test provider)',
];
const totalRows = preamble.length + doctorRows.length;

/** Keystroke times with a little human unevenness, the same on every visit. */
const keystrokes = Array.from(command, (_, index) => 70 + ((index * 37) % 50) + (command[index - 1] === ' ' ? 90 : 0));

function Prompt() {
  return (
    <span className="doc-ps">
      <span className="doc-user">you@studio</span> <span className="doc-path">~/fieldnotes-api</span> <span className="doc-sign">%</span>{' '}
    </span>
  );
}

function Doctor({ highlight }: { highlight: string | null }) {
  const ref = useRef<HTMLDivElement>(null);
  const live = useLive(ref);
  const [typed, setTyped] = useState(command.length);
  const [shown, setShown] = useState(totalRows);
  const [done, setDone] = useState(true);
  const played = useRef(false);

  useEffect(() => {
    if (!live || played.current) return;
    played.current = true;
    setTyped(0);
    setShown(0);
    setDone(false);
    const timers: number[] = [];
    const at = (delay: number, run: () => void) => timers.push(window.setTimeout(run, delay));
    let clock = 500;
    keystrokes.forEach((pause, index) => at((clock += pause), () => setTyped(index + 1)));
    // Return, then the CLI prints its header in one burst and the agent rows as it checks each one.
    clock += 420;
    at(clock, () => setShown(preamble.length));
    clock += 160;
    for (let count = preamble.length + 1; count <= totalRows; count += 1) at((clock += 34), () => setShown(count));
    at(clock + 180, () => setDone(true));
    return () => {
      timers.forEach((timer) => window.clearTimeout(timer));
      setTyped(command.length);
      setShown(totalRows);
      setDone(true);
    };
  }, [live]);

  const typing = typed < command.length;
  const waiting = !typing && shown === 0;
  return (
    <div ref={ref} className="doctor">
      <div className="doctor-bar">
        <span className="doctor-lights" aria-hidden="true"><i /><i /><i /></span>
        <span className="doctor-title"><strong>zsh</strong>~/fieldnotes-api</span>
        <span className="doctor-tag">Example</span>
      </div>
      <pre className="doctor-body" tabIndex={0} aria-label="Example output of meridian doctor">
        <span className="doc-line"><Prompt />{command.slice(0, typed)}{(typing || waiting) && <i className="doc-cursor" data-blink={waiting} />}</span>
        {preamble.map((line, index) => (
          <span key={line} className={cn('doc-line', index >= shown && 'is-hidden')}>{line}</span>
        ))}
        {doctorRows.map((row, index) => (
          <span key={row.id} className={cn('doc-line', preamble.length + index >= shown && 'is-hidden', row.id === highlight && 'is-hot')}>
            {'  '}<span className={row.ok ? 'doc-ok' : 'doc-miss'}>[{row.ok ? 'ok' : '--'}]</span>{' '}{row.columns}
            <span className={row.ok ? undefined : 'doc-miss'}>{row.status}</span>
          </span>
        ))}
        <span className={cn('doc-line', !done && 'is-hidden')}><Prompt /><i className="doc-cursor" data-blink /></span>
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
