import { Accordion, AccordionContent, AccordionItem, AccordionTrigger } from '@/components/ui/accordion';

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
  return (
    <Accordion className="faq-list" type="multiple">
      {questions.map(({ id, title, answer }) => (
        <AccordionItem key={id} value={id}>
          <AccordionTrigger>{title}</AccordionTrigger>
          <AccordionContent>{answer}</AccordionContent>
        </AccordionItem>
      ))}
    </Accordion>
  );
}
