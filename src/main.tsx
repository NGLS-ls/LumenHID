import {createRoot} from 'react-dom/client';
import App from './App.tsx';
import {TaskbarBatteryHub} from './components/TaskbarBatteryHub.tsx';
import './index.css';

const isBatteryHubView =
  typeof window !== 'undefined' &&
  new URLSearchParams(window.location.search).get('view') === 'battery-hub';

if (isBatteryHubView && typeof document !== 'undefined') {
  document.documentElement.classList.add('lumen-hub-window');
}

createRoot(document.getElementById('root')!).render(
  isBatteryHubView ? <TaskbarBatteryHub /> : <App />
);
