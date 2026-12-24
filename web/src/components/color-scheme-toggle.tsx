import { setColorScheme, useColorScheme } from '../color-scheme';
import { Icon } from './icons';

export function ColorSchemeToggle() {
  const dark = useColorScheme() === 'dark';
  return (
    <button
      type="button"
      className="icon-button color-scheme-toggle"
      aria-label="Dark theme"
      aria-pressed={dark}
      onClick={() => setColorScheme(dark ? 'light' : 'dark')}
    >
      <Icon name="moon" size={16} className="color-scheme-moon" />
      <Icon name="sun" size={16} className="color-scheme-sun" />
    </button>
  );
}
