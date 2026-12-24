import { createContext, useContext, useSyncExternalStore } from 'react';
import { POSTER } from './film-script';

type Clock = { get: () => number; set: (t: number) => void; subscribe: (listener: () => void) => () => void };

export function createClock(initial: number): Clock {
  let time = initial;
  const listeners = new Set<() => void>();
  return {
    get: () => time,
    set(next) {
      time = next;
      listeners.forEach((listener) => listener());
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
  };
}

export const ClockContext = createContext<Clock>(createClock(POSTER));

export function useFilm<V extends string | number | boolean | null>(select: (t: number) => V): V {
  const clock = useContext(ClockContext);
  return useSyncExternalStore(clock.subscribe, () => select(clock.get()), () => select(POSTER));
}

export function useAppear(at: number) {
  return useFilm((t) => (t < at ? 0 : t - at < 480 ? 2 : 1));
}
