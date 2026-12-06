import { createRoot } from 'react-dom/client';
import './styles.css';
import { App } from './App';
import { guardDrops } from './dropGuard';
import { applyPrefs, loadPrefs } from './prefs';

// Before the first paint, so a chosen theme doesn't flash the other one.
applyPrefs(document.documentElement, loadPrefs(window.localStorage));

// A file or link dropped where nothing takes it does nothing (`dropGuard.ts`).
guardDrops(window);

createRoot(document.getElementById('root')!).render(<App />);
