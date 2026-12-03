import { useId, useState } from 'react';

const questions = [
  {
    id: 'agents',
    title: 'Does Meridian include coding agents?',
    answer: 'No. Install and sign in to the agent CLI you want to use separately. Meridian discovers installed agents. Claude Code connects through its ACP bridge.',
  },
  {
    id: 'offline',
    title: 'Does local-first mean offline?',
    answer: 'No. Meridian runs agent processes and stores thread history on the workspace machine, but agents and configured model endpoints can still use the network and receive workspace content.',
  },
  {
    id: 'models',
    title: 'Can I use a custom model?',
    answer: 'Yes. With OpenCode 2.x on the Meridian host, you can connect OpenAI Chat Completions or Anthropic Messages endpoints. The model must support streaming and tool calls.',
  },
  {
    id: 'requirements',
    title: 'Do I need Rust or a separate server?',
    answer: 'No. The macOS DMG contains the desktop app and an embedded server. Rust is required only if you build from source.',
  },
];

export function FaqList() {
  const [open, setOpen] = useState<string[]>([]);
  const baseId = useId();
  return (
    <div className="faq-list">
      {questions.map(({ id, title, answer }) => {
        const expanded = open.includes(id);
        const buttonId = `${baseId}-${id}-button`;
        const panelId = `${baseId}-${id}-panel`;
        const toggle = () => setOpen((current) => (expanded ? current.filter((item) => item !== id) : [...current, id]));
        return (
          <div key={id} className="faq-item t-acc" data-open={expanded}>
            <h3>
              <button type="button" id={buttonId} aria-expanded={expanded} aria-controls={panelId} onClick={toggle}>
                <span>{title}</span>
                <span className="t-acc-chevron" aria-hidden="true">
                  <svg viewBox="0 0 16 16" width="14" height="14"><path d="M4 6l4 4 4-4" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" /></svg>
                </span>
              </button>
            </h3>
            <div className="t-acc-panel" id={panelId} role="region" aria-labelledby={buttonId}>
              <div className="t-acc-panel-inner"><p>{answer}</p></div>
            </div>
          </div>
        );
      })}
    </div>
  );
}
