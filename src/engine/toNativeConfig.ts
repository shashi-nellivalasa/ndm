import type { GovernanceConfig, NativeConfig, NativeEncryption, PausedBy } from './MaglevEngine.types.ts';
import { SPEED_PRESET_MAP, type KotlinOnlySettings, type MaglevSettings } from './MaglevSettings.types.ts';

/**
 * Pure mapping from persisted UI settings to the Rust `NativeConfig`.
 * Keys are snake_case because the object is serialized as-is and deserialized by serde.
 */

const ENCRYPTION_MAP: Record<MaglevSettings['network']['encryption'], NativeEncryption> = {
  REQUIRED: 'require',
  PREFERRED: 'prefer',
  DISABLED: 'disable',
};

function speedLimitBps(preset: MaglevSettings['bandwidth']['downloadPreset'], customBps: number): number {
  if (preset === 'CUSTOM') return Math.max(0, Math.floor(customBps || 0));
  return SPEED_PRESET_MAP[preset] ?? 0;
}

/** True when a proxy is enabled but its type is not SOCKS5 (the engine accepts socks5/socks5h only). */
function proxyUnsupported(proxy: MaglevSettings['network']['proxy']): boolean {
  return proxy.enabled && proxy.type !== 'SOCKS5';
}

/**
 * Builds `socks5h://user:pass@host:port` (remote DNS) with URL-encoded credentials.
 * Null when the proxy is off or its type is unsupported; check `proxyUnsupported` to tell the user why.
 */
function buildProxyUrl(proxy: MaglevSettings['network']['proxy']): string | null {
  if (!proxy.enabled || proxyUnsupported(proxy) || !proxy.host.trim() || !(proxy.port > 0)) return null;
  const scheme = 'socks5h';
  const user = proxy.username ? encodeURIComponent(proxy.username) : '';
  const pass = proxy.password ? encodeURIComponent(proxy.password) : '';
  const auth = user ? `${user}${pass ? `:${pass}` : ''}@` : '';
  const host = proxy.host.trim();
  const hostPart = host.includes(':') && !host.startsWith('[') ? `[${host}]` : host; // IPv6 literal
  return `${scheme}://${auth}${hostPart}:${Math.floor(proxy.port)}`;
}

export function toNativeConfig(settings: MaglevSettings): NativeConfig {
  const { network, bandwidth, storage, debrid } = settings;
  return {
    listen_port: network.listeningPort,
    enable_upnp: network.upnpEnabled,
    enable_dht: network.dhtEnabled,
    enable_lsd: network.lsdEnabled,
    enable_pex: network.pexEnabled,
    encryption: ENCRYPTION_MAP[network.encryption] ?? 'prefer',
    max_active_downloads: bandwidth.maxActiveDownloads,
    max_active_seeds: bandwidth.maxActiveUploads,
    max_connections_per_torrent: bandwidth.maxConnectionsPerTorrent,
    download_limit_bps: speedLimitBps(bandwidth.downloadPreset, bandwidth.downloadLimitBytesPerSec),
    upload_limit_bps: speedLimitBps(bandwidth.uploadPreset, bandwidth.uploadLimitBytesPerSec),
    seed_ratio_limit: bandwidth.seedingRatioLimit,
    seed_time_limit_mins: Math.floor(bandwidth.seedingDurationLimitSeconds / 60),
    peer_timeout_secs: bandwidth.peerTimeoutMins * 60,
    proxy_url: buildProxyUrl(network.proxy),
    ip_filter_path: network.ipFilterEnabled && network.ipFilterPath ? network.ipFilterPath : null,
    debrid_not_cached: debrid.notCached,
    debrid_remove_done: debrid.removeDone,
    sort_by_type: {
      enabled: storage.sortByType.enabled,
      folders: { ...storage.sortByType.folders },
    },
  };
}

/** Payload for `setGovernance`. Kotlin watches connectivity and battery; Rust only sees allowed/not allowed. */
export function toGovernance(settings: MaglevSettings): GovernanceConfig & KotlinOnlySettings {
  const { network, power, storage, appearance, bandwidth, debrid } = settings;
  return {
    wifiOnly: network.wifiOnly,
    ssidWhitelist: network.ssidWhitelistEnabled ? [...network.allowedSsids] : [],
    chargingOnly: power.downloadOnlyWhileCharging,
    batteryCutoffPct: power.batteryCutoffThreshold,
    autoExitOnComplete: power.autoExitOnComplete,
    resumeAfterRestart: power.resumeAfterRestart,
    vpnOnly: network.vpnOnly,
    seedOnMobileData: network.seedOnMobileData,
    quickAdd: storage.addWithoutAsking,
    // With the switch off Quick Share must act as direct, whatever default was saved.
    debridDefault: debrid.enabled === true ? debrid.downloadWith : 'maglev',
    appearanceMode: appearance.mode,
    hideFromGallery: storage.hideFromGallery,
    autoRetry: bandwidth.autoRetry,
    autoRetryDelayMin: bandwidth.autoRetryDelayMin,
    autoRetryAlways: bandwidth.autoRetryAlways,
  };
}

/** Governance reason tags that appear in `Snapshot.pausedBy`. */
export const GOVERNANCE_REASONS: Record<'wifiOnly' | 'chargingOnly' | 'batteryCutoff' | 'vpnOnly' | 'seedOnMobileData', PausedBy> = {
  seedOnMobileData: 'seed_metered',
  vpnOnly: 'vpn_required',
  wifiOnly: 'wifi_only',
  chargingOnly: 'charging_only',
  batteryCutoff: 'battery',
};

/**
 * Human labels for fields that only take effect after an engine restart
 * (port, dht, upnp, proxy in `nativeApplyConfig`).
 */
export function restartReasons(prev: NativeConfig, next: NativeConfig): string[] {
  const reasons: string[] = [];
  if (prev.listen_port !== next.listen_port) reasons.push('listening port');
  if (prev.enable_dht !== next.enable_dht) reasons.push('dht');
  if (prev.enable_upnp !== next.enable_upnp) reasons.push('upnp');
  if (prev.proxy_url !== next.proxy_url) reasons.push('proxy');
  if (prev.enable_lsd !== next.enable_lsd) reasons.push('local peer discovery');
  if (prev.ip_filter_path !== next.ip_filter_path) reasons.push('blocklist');
  return reasons;
}
