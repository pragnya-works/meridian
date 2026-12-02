import type { ComponentProps } from 'react';
import { Slot } from '@radix-ui/react-slot';

export function Button({ asChild = false, ...props }: ComponentProps<'button'> & { asChild?: boolean }) {
  const Comp = asChild ? Slot : 'button';
  return <Comp data-slot="button" {...props} />;
}
