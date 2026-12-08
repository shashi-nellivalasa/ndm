import { useEffect, useState } from 'preact/hooks';
import { MaglevMark } from './components/MaglevMark.tsx';
import { PixelIcon, type PixelIconName } from './components/PixelIcon.tsx';
import { Toast } from './components/Toast.tsx';
import { formatSpeed } from './constants/format.ts';
import { EngineProvider, useEngine } from './context/EngineContext.tsx';
import { SettingsProvider } from './context/SettingsContext.tsx';
import { ThemeProvider, useTheme } from './context/ThemeContext.tsx';
import { AssistantScreen, loadAssistantUiPrefs } from './screens/AssistantScreen.tsx';
import { BrowserScreen } from './screens/BrowserScreen.tsx';
import { FeedsScreen } from './screens/FeedsScreen.tsx';
import { SearchScreen } from './screens/SearchScreen.tsx';
import { SettingsScreen } from './screens/SettingsScreen.tsx';
import { StatsScreen } from './screens/StatsScreen.tsx';
import { TransfersScreen } from './screens/TransfersScreen.tsx';
import { useFeedsNewCount } from './utils/feeds.ts';
import { startFeedsBadge } from './utils/feedsBadgeStart.ts';

type TabId = 'transfers' | 'search' | 'feeds' | 'browse' | 'assistant' | 'stats' | 'settings';

const NAV_ITEMS: { id: TabId; label: string; icon: PixelIconName }[] = [
  { id: 'transfers', label: 'Transfers', icon: 'tab-transfers' },
  { id: 'search', label: 'Search', icon: 'tab-search' },
  { id: 'feeds', label: 'Feeds', icon: 'tab-feeds' },
  { id: 'browse', label: 'Browser', icon: 'browser' },
  { id: 'assistant', label: 'Assistant', icon: 'tab-assistant' },
  { id: 'stats', label: 'Stats', icon: 'bandwidth' },
  { id: 'settings', label: 'Settings', icon: 'tab-settings' },
];

const MOBILE_BAR_IDS: readonly TabId[] = ['transfers', 'search', 'feeds', 'browse', 'settings'];

function AppShell() {
  const { colors } = useTheme();
  const { totalDownBps, totalUpBps } = useEngine();
  const [tab, setTab] = useState<TabId>('transfers');
  const [assistantOn, setAssistantOn] = useState(() => loadAssistantUiPrefs().enabled);
  const feedsBadge = useFeedsNewCount();

  useEffect(() => startFeedsBadge(), []);

  const items = NAV_ITEMS.filter((it) => it.id !== 'assistant' || assistantOn);
  const mobileBarItems = NAV_ITEMS.filter((it) => MOBILE_BAR_IDS.includes(it.id));
  const activeTitle = items.find((i) => i.id === tab)?.label ?? 'Transfers';

  return (
    <div class="app-shell">
      <aside class="nav-rail" aria-label="Primary navigation">
        <div class="nav-brand">
          <MaglevMark height={20} />
          <span class="brand-wordmark" title="Nexus Download Manager" style={{ fontSize: 16, color: colors.text }}>NDM</span>
        </div>
        {items.map((item) => (
          <button
            key={item.id}
            class={`nav-item ${tab === item.id ? 'active' : ''}`}
            onClick={() => setTab(item.id)}
          >
            <PixelIcon
              name={item.icon}
              size={20}
              color={tab === item.id ? colors.accentText : colors.textMuted}
            />
            <span>{item.label}</span>
            {item.id === 'feeds' && feedsBadge > 0 && (
              <span class="nav-badge mono">{feedsBadge > 99 ? '99+' : feedsBadge}</span>
            )}
            {item.id !== 'feeds' && tab === item.id && <span class="nav-dot" style={{ marginLeft: 'auto' }} />}
          </button>
        ))}
      </aside>

      <main class="main-area">
        <header class="top-header">
          <div class="header-title-wrap">
            <h1 class="heading" style={{ fontSize: 18 }}>{activeTitle}</h1>
          </div>
          <div class="header-right">
            <div class="header-rates mono">
              <span style={{ color: totalDownBps > 0 ? colors.download : colors.textMuted }}>
                ↓ {formatSpeed(totalDownBps)}
              </span>
              <span style={{ color: totalUpBps > 0 ? colors.upload : colors.textMuted }}>
                ↑ {formatSpeed(totalUpBps)}
              </span>
            </div>
            <div class="mobile-header-actions">
              {assistantOn && (
                <button
                  class={`icon-btn ${tab === 'assistant' ? 'active' : ''}`}
                  onClick={() => setTab('assistant')}
                  aria-label="Assistant"
                  title="Assistant"
                >
                  <PixelIcon
                    name="tab-assistant"
                    size={16}
                    color={tab === 'assistant' ? colors.accentText : colors.textMuted}
                  />
                </button>
              )}
              <button
                class={`icon-btn ${tab === 'stats' ? 'active' : ''}`}
                onClick={() => setTab('stats')}
                aria-label="Stats"
                title="Stats"
              >
                <PixelIcon
                  name="bandwidth"
                  size={16}
                  color={tab === 'stats' ? colors.accentText : colors.textMuted}
                />
              </button>
            </div>
          </div>
        </header>

        <div class="page-scroll" style={tab === 'browse' || tab === 'assistant' ? { display: 'flex', flexDirection: 'column' } : undefined}>
          {tab === 'transfers' && <TransfersScreen />}
          {tab === 'search' && <SearchScreen />}
          {tab === 'feeds' && <FeedsScreen />}
          <div style={{ display: tab === 'browse' ? 'flex' : 'none', flexDirection: 'column', flex: 1, minHeight: 0 }}>
            <BrowserScreen active={tab === 'browse'} />
          </div>
          {tab === 'assistant' && <AssistantScreen />}
          {tab === 'stats' && <StatsScreen />}
          {tab === 'settings' && (
            <SettingsScreen onAssistantToggle={() => setAssistantOn(loadAssistantUiPrefs().enabled)} />
          )}
        </div>
      </main>

      <nav class="tab-bar-mobile" aria-label="Bottom tabs">
        {mobileBarItems.map((item) => (
          <button
            key={item.id}
            class={`tab-mobile-btn ${tab === item.id ? 'active' : ''}`}
            onClick={() => setTab(item.id)}
          >
            <PixelIcon
              name={item.icon}
              size={20}
              color={tab === item.id ? colors.accentText : colors.textMuted}
            />
            <span>{item.label}</span>
            {item.id === 'feeds' && feedsBadge > 0 && (
              <span class="tab-mobile-badge mono">{feedsBadge > 99 ? '99+' : feedsBadge}</span>
            )}
          </button>
        ))}
      </nav>

      <Toast />
    </div>
  );
}

export function App() {
  return (
    <SettingsProvider>
      <ThemeProvider>
        <EngineProvider>
          <AppShell />
        </EngineProvider>
      </ThemeProvider>
    </SettingsProvider>
  );
}
