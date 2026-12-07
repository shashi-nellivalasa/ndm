import { createContext, type ComponentChildren } from 'preact';
import { useContext, useEffect, useState } from 'preact/hooks';
import type { MaglevSettings } from '../engine/MaglevSettings.types.ts';
import { settingsStore } from '../engine/settingsStore.ts';
import { maglevBridge } from '../engine/tauriBridge.ts';

interface SettingsContextValue {
  settings: MaglevSettings;
  updateSettings: (
    updater: Partial<MaglevSettings> | ((prev: MaglevSettings) => Partial<MaglevSettings>),
  ) => void;
  resetSettings: () => void;
}

const SettingsContext = createContext<SettingsContextValue>({
  settings: settingsStore.getSettings(),
  updateSettings: () => {},
  resetSettings: () => {},
});

export function SettingsProvider({ children }: { children: ComponentChildren }) {
  const [settings, setSettings] = useState<MaglevSettings>(() => settingsStore.getSettings());

  useEffect(() => {
    const unsub = settingsStore.subscribe((next) => setSettings(next));
    return unsub;
  }, []);

  const updateSettings = (
    updater: Partial<MaglevSettings> | ((prev: MaglevSettings) => Partial<MaglevSettings>),
  ) => {
    const next = settingsStore.updateSettings(updater);
    if (maglevBridge.isInitialized()) {
      void maglevBridge.applyConfig(next).catch(() => {});
    }
  };

  const resetSettings = () => {
    const next = settingsStore.resetToDefaults();
    if (maglevBridge.isInitialized()) {
      void maglevBridge.applyConfig(next).catch(() => {});
    }
  };

  return (
    <SettingsContext.Provider value={{ settings, updateSettings, resetSettings }}>
      {children}
    </SettingsContext.Provider>
  );
}

export function useSettings(): SettingsContextValue {
  return useContext(SettingsContext);
}
