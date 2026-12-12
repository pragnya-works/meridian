import type { ReactNode } from 'react';
import { Icon } from './icons';
import { ProviderIcon, providerIcons } from './provider-icon';

// The desktop app's composer menu (`pickers/turn_menu.rs` in meridian-ui),
// shared by the hero film and the demos. It holds no state: what is open and
// what the pointer is on arrive as props.

type Model = { name: string; about: string };
type Agent = { id: string; name: string; icon: string; models: readonly Model[]; more?: boolean };

// The first model of each list is the agent's default.
export const menuAgents = {
  claude: {
    id: 'claude',
    name: 'Claude Code',
    icon: providerIcons.claude,
    models: [
      { name: 'Sonnet 5.5', about: 'Balanced for everyday coding' },
      { name: 'Opus 5.5', about: 'Most capable, for complex work' },
      { name: 'Haiku 5.5', about: 'Fastest, for quick edits' },
    ],
  },
  codex: {
    id: 'codex',
    name: 'Codex',
    icon: providerIcons.codex,
    models: [
      { name: 'GPT-5.5', about: 'For complex coding and research' },
      { name: 'GPT-5.5 mini', about: 'Fast and light for everyday tasks' },
      { name: 'GPT-5.4', about: 'Previous generation coding model' },
      { name: 'GPT-5.3-Codex', about: 'Tuned for long-running tasks' },
    ],
    more: true,
  },
  opencode: { id: 'opencode', name: 'OpenCode', icon: providerIcons.opencode, models: [{ name: 'Default model', about: '' }] },
} as const satisfies Record<string, Agent>;

const agentList = [
  menuAgents.claude,
  menuAgents.codex,
  menuAgents.opencode,
  { id: 'gemini', name: 'Gemini CLI', icon: providerIcons.gemini },
  { id: 'droid', name: 'Factory Droid', icon: providerIcons.droid },
];

type TriggerProps = {
  agent: Agent;
  model?: string;
  effort?: { name: string; top: boolean };
  open?: boolean;
  hover?: boolean;
  pressed?: boolean;
  target?: string;
};

/** The composer's one button: the agent's mark, the model and its effort. */
export function TurnTrigger({ agent, model = agent.models[0].name, effort, open, hover, pressed, target }: TriggerProps) {
  return (
    <span className="turn-trigger" data-film-target={target} data-hover={hover || open} data-pressed={pressed}>
      <ProviderIcon key={agent.id} src={agent.icon} size={13} />
      <span key={model} className="turn-swap">{model}</span>
      {effort && <span key={effort.name} className="turn-effort turn-swap" data-top={effort.top}>{effort.name}</span>}
      <Icon name="caret-down" size={9} className="turn-caret" data-open={open} />
    </span>
  );
}

type MenuProps = {
  agent: Agent;
  /** The name of the model ticked; the agent's default when left out. */
  model?: string;
  /** The effort row, with the brain that shows how deep the level is. */
  effort?: { name: string; brain: ReactNode };
  side?: 'agent' | 'effort' | null;
  /** The effort slider, shown beside its row. */
  slider?: ReactNode;
  hover?: string | null;
};

export function TurnMenu({ agent, model = agent.models[0].name, effort, side, slider, hover }: MenuProps) {
  return (
    <span className="turn-menu">
      <span key={agent.id} className="turn-models">
        {agent.models.map((option, index) => (
          <span key={option.name} className="turn-model" data-hover={hover === option.name}>
            <span className="turn-model-copy">
              <strong>{option.name}{index === 0 && <em>Default</em>}</strong>
              {option.about && <small>{option.about}</small>}
            </span>
            {option.name === model && <Icon name="check" size={11} className="turn-check" />}
          </span>
        ))}
        {agent.more && <span className="turn-row">More models<Icon name="caret-down" size={9} className="turn-next" /></span>}
      </span>
      <i className="turn-rule" />
      {effort && (
        <span className="turn-row" data-film-target="effort" data-hover={hover === 'effort' || side === 'effort'}>
          Effort
          <span className="turn-value">{effort.brain}{effort.name}</span>
          <Icon name="caret-down" size={9} className="turn-next" />
          {side === 'effort' && <span className="turn-side">{slider}</span>}
        </span>
      )}
      <span className="turn-row" data-film-target="agent-row" data-hover={hover === 'agent' || side === 'agent'}>
        Agent
        <span className="turn-value">{agent.name}</span>
        <Icon name="caret-down" size={9} className="turn-next" />
        {side === 'agent' && (
          <span className="turn-side turn-agents">
            {agentList.map((option) => (
              <span key={option.id} className="turn-row" data-film-target={option.id === 'codex' ? 'pick-codex' : undefined} data-hover={hover === option.id}>
                <ProviderIcon src={option.icon} size={13} />
                {option.name}
                {option.id === agent.id && <Icon name="check" size={11} className="turn-check" />}
              </span>
            ))}
          </span>
        )}
      </span>
    </span>
  );
}
