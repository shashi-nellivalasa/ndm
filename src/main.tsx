import { render } from 'preact';
import './styles/app.css';
import { hydrateKv } from './engine/kv.ts';
import { settingsStore } from './engine/settingsStore.ts';
import { App } from './App.tsx';

async function bootstrap() {
  await hydrateKv();
  settingsStore.reload();
  const root = document.getElementById('app');
  if (root) {
    render(<App />, root);
  }
}

void bootstrap();
