import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from 'react';
import { cn } from '@/lib/utils';
import { Icon } from './icons';
import { SuccessCheck } from './motion';

type Toast = { id: number; text: string; ok: boolean };

const ToastContext = createContext<(text: string, ok?: boolean) => void>(() => {});

export const useToast = () => useContext(ToastContext);

export async function copyText(text: string) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

export function ToastProvider({ children }: { children: ReactNode }) {
  const [toast, setToast] = useState<Toast | null>(null);
  const [open, setOpen] = useState(false);
  const timer = useRef(0);

  const show = useCallback((text: string, ok = true) => {
    window.clearTimeout(timer.current);
    setToast((current) => ({ id: (current?.id ?? 0) + 1, text, ok }));
    setOpen(true);
    timer.current = window.setTimeout(() => setOpen(false), 2400);
  }, []);

  useEffect(() => () => window.clearTimeout(timer.current), []);

  return (
    <ToastContext.Provider value={show}>
      {children}
      <div className="toast-dock" role="status" aria-live="polite">
        <div className={cn('toast t-toast', open && 'is-open')}>
          {toast && (
            <>
              {toast.ok ? <SuccessCheck key={toast.id} state="in" size={13} /> : <Icon name="warning" size={13} />}
              <span>{toast.text}</span>
            </>
          )}
        </div>
      </div>
    </ToastContext.Provider>
  );
}
