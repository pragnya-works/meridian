import type { CSSProperties } from 'react';
import { cn } from '@/lib/utils';
import auggieIcon from '../../assets/providers/auggie.svg';
import claudeIcon from '../../assets/providers/claude.svg';
import codexIcon from '../../assets/providers/codex.svg';
import devinIcon from '../../assets/providers/devin.svg';
import droidIcon from '../../assets/providers/factory-droid.svg';
import geminiIcon from '../../assets/providers/gemini.svg';
import gooseIcon from '../../assets/providers/goose.svg';
import kiloIcon from '../../assets/providers/kilo.svg';
import kiroIcon from '../../assets/providers/kiro.svg';
import opencodeIcon from '../../assets/providers/opencode.svg';
import qwenIcon from '../../assets/providers/qwen.svg';

/** The provider marks are single-colour SVGs; masking lets them take `currentColor`. */
export function ProviderIcon({ src, size = 16, className }: { src: string; size?: number; className?: string }) {
  const image = `url("${src}")`;
  const style: CSSProperties = { width: size, height: size, WebkitMaskImage: image, maskImage: image };
  return <span className={cn('provider-icon', className)} style={style} aria-hidden="true" />;
}

export const providerIcons = {
  auggie: auggieIcon,
  claude: claudeIcon,
  codex: codexIcon,
  devin: devinIcon,
  droid: droidIcon,
  gemini: geminiIcon,
  goose: gooseIcon,
  kilo: kiloIcon,
  kiro: kiroIcon,
  opencode: opencodeIcon,
  qwen: qwenIcon,
};

/**
 * Presets from crates/meridian-provider/src/catalog.rs, in catalog order.
 * `hint` is the preset's install hint, which `meridian doctor` prints when the agent is missing.
 */
export const agents = [
  { id: 'claude', name: 'Claude Code', icon: claudeIcon, protocol: 'Acp', bin: 'claude-agent-acp', hint: 'npm i -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp' },
  { id: 'codex', name: 'Codex', icon: codexIcon, protocol: 'CodexAppServer', bin: 'codex', hint: 'npm i -g @openai/codex' },
  { id: 'opencode', name: 'OpenCode', icon: opencodeIcon, protocol: 'Acp', bin: 'opencode', hint: 'curl -fsSL https://opencode.ai/install | bash' },
  { id: 'kiro', name: 'Kiro', icon: kiroIcon, protocol: 'Acp', bin: 'kiro-cli', hint: 'Install Kiro CLI from https://kiro.dev' },
  { id: 'devin', name: 'Devin', icon: devinIcon, protocol: 'Acp', bin: 'devin', hint: 'Install Devin CLI from https://devin.ai' },
  { id: 'factory-droid', name: 'Factory Droid', icon: droidIcon, protocol: 'Acp', bin: 'droid', hint: 'Install Droid CLI from https://docs.factory.com/ide-integrations' },
  { id: 'gemini', name: 'Gemini CLI', icon: geminiIcon, protocol: 'Acp', bin: 'gemini', hint: 'npm i -g @google/gemini-cli' },
  { id: 'qwen', name: 'Qwen Code', icon: qwenIcon, protocol: 'Acp', bin: 'qwen', hint: 'npm i -g @qwen-code/qwen-code' },
  { id: 'kilo', name: 'Kilo Code', icon: kiloIcon, protocol: 'Acp', bin: 'kilo', hint: 'npm i -g @kilocode/cli' },
  { id: 'goose', name: 'Goose', icon: gooseIcon, protocol: 'Acp', bin: 'goose', hint: 'Install Goose from https://block.github.io/goose' },
  { id: 'auggie', name: 'Auggie', icon: auggieIcon, protocol: 'Acp', bin: 'auggie', hint: 'npm i -g @augmentcode/auggie' },
] as const;

export type Agent = (typeof agents)[number];
