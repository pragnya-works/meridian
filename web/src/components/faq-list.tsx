import { useId, useState } from 'react';
import { faq as questions } from '../faq';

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
