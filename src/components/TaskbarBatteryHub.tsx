import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Headphones,
  Keyboard,
  Mouse,
  Power,
  RefreshCw,
  Settings,
  Zap,
} from 'lucide-react';
import type { PeripheralDevice } from '../types/peripheral';
import {
  exitApplication,
  getTaskbarHubSettings,
  openDeviceFromHub,
  refreshNativeBatteries,
  saveTaskbarHubSettings,
  scanNativeWindowsDevices,
  setTaskbarHubEnabled,
  setTaskbarHubExpanded,
  showMainWindow,
  updateTrayBatterySummary,
  type TaskbarHubSettings,
  type TelemetryEventPayload,
} from '../services/deviceBridge';
import {
  getBatteryVisualLevel,
  pickFeaturedCapsuleDevice,
  sortDevicesByBattery,
  type BatteryVisualLevel,
} from '../utils/taskbarHub';

const DEFAULT_HUB_SETTINGS: TaskbarHubSettings = {
  enabled: true,
  display_mode: 'tray',
  strategy: 'lowest',
  refresh_interval_secs: 30,
  keep_running_on_close: true,
  auto_start: false,
  offset_right_px: 220,
  theme: 'auto',
};

const PROTOCOL_BADGES: Record<PeripheralDevice['activeProtocol'], string> = {
  '2.4g': '2.4G',
  bluetooth: '蓝牙',
  usb: 'USB 有线',
};

function DeviceIcon({
  category,
  className,
}: {
  category: PeripheralDevice['category'];
  className?: string;
}) {
  if (category === 'keyboard') return <Keyboard className={className} strokeWidth={1.9} />;
  if (category === 'mouse') return <Mouse className={className} strokeWidth={1.9} />;
  return <Headphones className={className} strokeWidth={1.9} />;
}

function ChargingMiniBatteryIcon() {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true"
      className="shrink-0"
    >
      <rect x="7" y="4" width="10" height="17" rx="2.5" stroke="#FFFFFF" strokeWidth="1.9" />
      <path d="M10 2.2h4" stroke="#FFFFFF" strokeWidth="2" strokeLinecap="round" />
      <rect className="lumen-charge-bar-3" x="9.5" y="7.2" width="5" height="2.6" rx="0.8" fill="#FFFFFF" />
      <rect className="lumen-charge-bar-2" x="9.5" y="11.1" width="5" height="2.6" rx="0.8" fill="#FFFFFF" />
      <rect className="lumen-charge-bar-1" x="9.5" y="15" width="5" height="2.6" rx="0.8" fill="#FFFFFF" />
    </svg>
  );
}

function visualColors(level: BatteryVisualLevel) {
  if (level === 'low') {
    return { text: '#DC2626', bar: '#EF4444', dot: '#FB7185' };
  }
  if (level === 'warn') {
    return { text: '#D97706', bar: '#F59E0B', dot: '#FBBF24' };
  }
  if (level === 'charging' || level === 'good') {
    return { text: '#16A34A', bar: '#22C55E', dot: '#4ADE80' };
  }
  return { text: '#64748B', bar: '#94A3B8', dot: '#CBD5E1' };
}

function formatNowHm(): string {
  const d = new Date();
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

export function TaskbarBatteryHub() {
  const [devices, setDevices] = useState<PeripheralDevice[]>([]);
  const [settings, setSettings] = useState<TaskbarHubSettings>(DEFAULT_HUB_SETTINGS);
  const [expanded, setExpanded] = useState(false);
  const [caretRightPx, setCaretRightPx] = useState<number>(32);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [updatedAt, setUpdatedAt] = useState<string>(() => formatNowHm());
  const [carouselIdx, setCarouselIdx] = useState(0);
  const [systemDark, setSystemDark] = useState<boolean>(() =>
    typeof window !== 'undefined' && window.matchMedia
      ? window.matchMedia('(prefers-color-scheme: dark)').matches
      : false
  );

  const popoverRef = useRef<HTMLDivElement | null>(null);
  const capsuleRef = useRef<HTMLButtonElement | null>(null);

  const isDark = settings.theme === 'dark' || (settings.theme !== 'light' && systemDark);
  const isTrayMode = settings.display_mode !== 'capsule';

  useEffect(() => {
    if (typeof window === 'undefined' || !window.matchMedia) return;
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = (e: MediaQueryListEvent) => setSystemDark(e.matches);
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  }, []);

  const loadFullDevices = useCallback(async () => {
    setRefreshing(true);
    const [found, loadedSettings] = await Promise.all([
      scanNativeWindowsDevices(),
      getTaskbarHubSettings(),
    ]);
    setDevices(found);
    if (loadedSettings) {
      setSettings(loadedSettings);
    }
    setUpdatedAt(formatNowHm());
    setRefreshing(false);
  }, []);

  const refreshBatteriesLight = useCallback(async () => {
    setRefreshing(true);
    const updates = await refreshNativeBatteries();
    if (updates.length > 0) {
      const incomingSig = updates
        .map((u) => `${u.vendor_id}:${u.product_id}`)
        .sort()
        .join(',');
      let needsFullRescan = false;
      setDevices((prev) => {
        if (prev.length === 0) return prev;
        const currentSig = prev
          .map((d) => `${d.vendorId}:${d.productId}`)
          .sort()
          .join(',');
        if (currentSig !== incomingSig) {
          needsFullRescan = true;
          return prev;
        }
        return prev.map((dev) => {
          const hit = updates.find(
            (u) =>
              (u.vendor_id === dev.vendorId && u.product_id === dev.productId) ||
              u.product_name === dev.name
          );
          if (!hit) return dev;
          return {
            ...dev,
            name: hit.product_name || dev.name,
            batteryPercent: hit.battery_percent ?? dev.batteryPercent,
            charging: hit.charging || hit.battery_source === 'wired',
            batterySource:
              hit.battery_percent !== null ? hit.battery_source : dev.batterySource,
            firmwareVersion: hit.firmware_version || dev.firmwareVersion,
          };
        });
      });
      if (needsFullRescan) {
        const found = await scanNativeWindowsDevices();
        if (found.length > 0) setDevices(found);
      }
    }
    setUpdatedAt(formatNowHm());
    setRefreshing(false);
  }, []);

  useEffect(() => {
    void loadFullDevices();
  }, [loadFullDevices]);

  // Background interval polling driven by user-configured frequency
  useEffect(() => {
    const ms = Math.max(15, settings.refresh_interval_secs || 30) * 1000;
    const timer = window.setInterval(() => {
      void refreshBatteriesLight();
    }, ms);
    return () => window.clearInterval(timer);
  }, [refreshBatteriesLight, settings.refresh_interval_secs]);

  // Carousel rotation timer when carousel strategy is selected
  useEffect(() => {
    if (settings.strategy !== 'carousel' || devices.length <= 1) return;
    const timer = window.setInterval(() => {
      setCarouselIdx((idx) => (idx + 1) % Math.max(1, devices.length));
    }, 4500);
    return () => window.clearInterval(timer);
  }, [settings.strategy, devices.length]);

  // Listen to passive telemetry, tray refresh trigger, settings updates, and Rust window state
  useEffect(() => {
    const onTelemetry = (ev: Event) => {
      const detail = (ev as CustomEvent<TelemetryEventPayload>).detail;
      if (!detail) return;
      setDevices((prev) =>
        prev.map((dev) => {
          const exactMatch =
            dev.vendorId === detail.vendor_id && dev.productId === detail.product_id;
          const inphicTransportSwitch =
            detail.vendor_id === '0x1D57' && dev.vendorId === '0x1D57';
          if (!exactMatch && !inphicTransportSwitch) {
            return dev;
          }
          return {
            ...dev,
            name: detail.product_name || dev.name,
            batteryPercent: detail.battery_percent ?? dev.batteryPercent,
            charging: detail.charging,
            batterySource:
              detail.battery_percent !== null ? detail.battery_source : dev.batterySource,
          };
        })
      );
      setUpdatedAt(formatNowHm());
    };

    const onHubState = (ev: Event) => {
      const detail = (
        ev as CustomEvent<{
          expanded?: boolean;
          displayMode?: string;
          caretRightPx?: number | null;
        }>
      ).detail;
      if (typeof detail?.expanded === 'boolean') {
        setExpanded(detail.expanded);
        if (!detail.expanded) {
          setSettingsOpen(false);
        } else {
          void refreshBatteriesLight();
        }
      }
      if (typeof detail?.caretRightPx === 'number') {
        setCaretRightPx(detail.caretRightPx);
      }
    };

    const onHubSettings = (ev: Event) => {
      const detail = (ev as CustomEvent<TaskbarHubSettings>).detail;
      if (detail) {
        setSettings(detail);
      }
    };

    const onHubRefresh = () => {
      void loadFullDevices();
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && expanded) {
        setExpanded(false);
        setSettingsOpen(false);
        void setTaskbarHubExpanded(false);
      }
    };

    window.addEventListener('lumen-telemetry', onTelemetry);
    window.addEventListener('lumen-hub-state', onHubState);
    window.addEventListener('lumen-hub-settings', onHubSettings);
    window.addEventListener('lumen-hub-refresh', onHubRefresh);
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('lumen-telemetry', onTelemetry);
      window.removeEventListener('lumen-hub-state', onHubState);
      window.removeEventListener('lumen-hub-settings', onHubSettings);
      window.removeEventListener('lumen-hub-refresh', onHubRefresh);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [expanded, loadFullDevices, refreshBatteriesLight]);

  const sortedDevices = useMemo(() => sortDevicesByBattery(devices), [devices]);
  const featured = useMemo(
    () => pickFeaturedCapsuleDevice(devices, settings.strategy, carouselIdx),
    [devices, settings.strategy, carouselIdx]
  );

  // Sync featured battery badge & multi-line tooltip back to native Windows System Tray icon
  useEffect(() => {
    if (!settings.enabled || !isTrayMode) return;
    const lines = ['LumenHID 外设电量'];
    if (sortedDevices.length === 0) {
      lines.push('暂未检测到外接键鼠或蓝牙耳机');
    } else {
      for (const d of sortedDevices.slice(0, 5)) {
        const pctLabel =
          d.batteryPercent !== null
            ? `${d.batteryPercent}%${d.charging ? ' ⚡' : ''}`
            : d.activeProtocol === 'usb' || d.batterySource === 'wired'
              ? '有线'
              : '未知';
        lines.push(`${d.name}: ${pctLabel}`);
      }
    }
    void updateTrayBatterySummary(
      featured?.batteryPercent ?? null,
      Boolean(featured?.charging),
      lines.join('\n')
    );
  }, [settings.enabled, isTrayMode, featured, sortedDevices]);

  const desiredPanelHeight = useMemo(() => {
    const visibleRows = Math.min(4, Math.max(1, sortedDevices.length));
    const settingsExtra = settingsOpen ? 248 : 0;
    const baseHeight = isTrayMode ? 124 : 156;
    return Math.min(520, Math.max(244, baseHeight + visibleRows * 56 + settingsExtra));
  }, [sortedDevices.length, settingsOpen, isTrayMode]);

  useEffect(() => {
    if (!expanded) return;
    void setTaskbarHubExpanded(true, desiredPanelHeight);
  }, [expanded, desiredPanelHeight]);

  const handleToggleCapsule = () => {
    const next = !expanded;
    setExpanded(next);
    if (!next) {
      setSettingsOpen(false);
      void setTaskbarHubExpanded(false);
    } else {
      void setTaskbarHubExpanded(true, desiredPanelHeight);
      void refreshBatteriesLight();
    }
  };

  const handleUpdateSettings = (patch: Partial<TaskbarHubSettings>) => {
    const next = { ...settings, ...patch };
    setSettings(next);
    void saveTaskbarHubSettings(next).then((res) => {
      if (res.ok) setSettings(res.data);
    });
  };

  const handleJumpToDevice = (dev: PeripheralDevice) => {
    setExpanded(false);
    setSettingsOpen(false);
    void openDeviceFromHub(dev.id, dev.category);
  };

  const featuredLevel = getBatteryVisualLevel(
    featured?.batteryPercent ?? null,
    Boolean(featured?.charging)
  );
  const isChargingFeatured = Boolean(featured?.charging);
  const isLowAlert = featuredLevel === 'low';

  const capsuleText =
    featured && featured.batteryPercent !== null
      ? `${featured.batteryPercent}%`
      : featured?.activeProtocol === 'usb' || featured?.batterySource === 'wired'
        ? '有线'
        : '--';

  const capsuleTitle = featured
    ? `${featured.name}: ${
        featured.batteryPercent !== null ? `${featured.batteryPercent}%` : '暂未上报电量'
      }${featured.charging ? '（充电中）' : ''} — 点击展开外设电量面板`
    : 'LumenHID 外设电量胶囊 — 点击展开';

  const caretOffsetStyle = isTrayMode
    ? { right: `${Math.max(20, Math.min(284, caretRightPx - 6))}px` }
    : { right: '28px' };

  return (
    <div
      className="flex h-screen w-screen flex-col items-end justify-end overflow-hidden bg-transparent p-[2px] select-none"
      onClick={(e) => {
        if (
          expanded &&
          popoverRef.current &&
          !popoverRef.current.contains(e.target as Node) &&
          (!capsuleRef.current || !capsuleRef.current.contains(e.target as Node))
        ) {
          setExpanded(false);
          setSettingsOpen(false);
          void setTaskbarHubExpanded(false);
        }
      }}
    >
      {/* Expanded Frosted-Glass Popover (shared by both Native System Tray & Floating Capsule modes) */}
      {(expanded || isTrayMode) && (
        <div
          ref={popoverRef}
          className={`relative w-[320px] rounded-2xl border shadow-2xl backdrop-blur-xl transition-all ${
            isTrayMode ? 'mb-1.5' : 'mb-2'
          } ${
            expanded ? 'opacity-100' : 'pointer-events-none opacity-0'
          } ${
            isDark
              ? 'border-white/15 bg-[#1A1F26]/94 text-[#F1F5F9]'
              : 'border-white/80 bg-[#F6F8FA]/95 text-[#181C20]'
          }`}
        >
          {/* Header */}
          <div className="flex items-center justify-between px-4 pt-3.5 pb-2.5">
            <div className="flex min-w-0 items-center gap-2">
              <span className="text-sm font-semibold tracking-tight">外设电量</span>
              <span
                className={`rounded px-1.5 py-0.5 text-[11px] font-medium ${
                  isDark
                    ? 'bg-[#2B6B68]/35 text-[#8EE0D8]'
                    : 'bg-[#EBF3F2] text-[#1D4E4C]'
                }`}
              >
                {settings.strategy === 'carousel' ? '轮播外设' : '最低优先'}
              </span>
            </div>

            <div className="flex items-center gap-1.5">
              <button
                type="button"
                onClick={() => void loadFullDevices()}
                title="立即扫描并刷新外设电量"
                className={`flex h-7 w-7 items-center justify-center rounded-lg border transition-colors ${
                  isDark
                    ? 'border-white/10 bg-white/5 hover:bg-white/10'
                    : 'border-black/10 bg-black/[0.04] hover:bg-black/[0.08]'
                }`}
              >
                <RefreshCw className={`h-3.5 w-3.5 ${refreshing ? 'animate-spin' : ''}`} />
              </button>

              <button
                type="button"
                onClick={() => setSettingsOpen((v) => !v)}
                title="任务栏 Hub 设置"
                className={`flex h-7 items-center gap-1 rounded-lg border px-2 transition-colors ${
                  settingsOpen
                    ? isDark
                      ? 'border-[#5FC2B9]/50 bg-[#2B6B68]/40 text-white'
                      : 'border-[#2B6B68]/40 bg-[#EBF3F2] text-[#1D4E4C]'
                    : isDark
                      ? 'border-white/10 bg-white/5 hover:bg-white/10'
                      : 'border-black/10 bg-black/[0.04] hover:bg-black/[0.08]'
                }`}
              >
                <Settings className="h-3.5 w-3.5" />
                <ChevronDown
                  className={`h-3 w-3 opacity-75 transition-transform ${
                    settingsOpen ? 'rotate-180' : ''
                  }`}
                />
              </button>
            </div>
          </div>

          {/* Inline Settings Drawer */}
          {settingsOpen && (
            <div
              className={`mx-4 mb-2.5 space-y-2 rounded-xl border p-2.5 text-xs ${
                isDark
                  ? 'border-white/10 bg-white/[0.05]'
                  : 'border-black/10 bg-black/[0.03]'
              }`}
            >
              <div className="flex items-center justify-between gap-2">
                <span className="opacity-80">任务栏驻留形式</span>
                <select
                  value={settings.display_mode}
                  onChange={(e) => handleUpdateSettings({ display_mode: e.target.value })}
                  className={`rounded border px-2 py-0.5 text-xs ${
                    isDark
                      ? 'border-white/15 bg-[#12161C] text-white'
                      : 'border-black/15 bg-white text-[#181C20]'
                  }`}
                >
                  <option value="tray">原生系统托盘（推荐）</option>
                  <option value="capsule">任务栏悬浮胶囊</option>
                </select>
              </div>

              <div className="flex items-center justify-between gap-2">
                <span className="opacity-80">显示策略</span>
                <select
                  value={settings.strategy}
                  onChange={(e) => handleUpdateSettings({ strategy: e.target.value })}
                  className={`rounded border px-2 py-0.5 text-xs ${
                    isDark
                      ? 'border-white/15 bg-[#12161C] text-white'
                      : 'border-black/15 bg-white text-[#181C20]'
                  }`}
                >
                  <option value="lowest">最低电量优先</option>
                  <option value="carousel">轮播各外设</option>
                </select>
              </div>

              <div className="flex items-center justify-between gap-2">
                <span className="opacity-80">后台刷新频率</span>
                <select
                  value={settings.refresh_interval_secs}
                  onChange={(e) =>
                    handleUpdateSettings({ refresh_interval_secs: Number(e.target.value) })
                  }
                  className={`rounded border px-2 py-0.5 text-xs ${
                    isDark
                      ? 'border-white/15 bg-[#12161C] text-white'
                      : 'border-black/15 bg-white text-[#181C20]'
                  }`}
                >
                  <option value={15}>每 15 秒</option>
                  <option value={30}>每 30 秒</option>
                  <option value={60}>每 60 秒</option>
                </select>
              </div>

              <div className="flex items-center justify-between gap-2">
                <span className="opacity-80">弹窗主题</span>
                <select
                  value={settings.theme}
                  onChange={(e) => handleUpdateSettings({ theme: e.target.value })}
                  className={`rounded border px-2 py-0.5 text-xs ${
                    isDark
                      ? 'border-white/15 bg-[#12161C] text-white'
                      : 'border-black/15 bg-white text-[#181C20]'
                  }`}
                >
                  <option value="auto">跟随系统</option>
                  <option value="light">浅色毛玻璃</option>
                  <option value="dark">深色毛玻璃</option>
                </select>
              </div>

              {!isTrayMode && (
                <div className="flex items-center justify-between gap-2">
                  <span className="opacity-80">胶囊右距微调</span>
                  <div className="flex items-center gap-1 font-mono tabular-nums">
                    <button
                      type="button"
                      onClick={() =>
                        handleUpdateSettings({
                          offset_right_px: Math.max(40, settings.offset_right_px - 24),
                        })
                      }
                      className={`rounded border px-1.5 py-0.5 text-[11px] ${
                        isDark
                          ? 'border-white/15 bg-white/5 hover:bg-white/10'
                          : 'border-black/15 bg-white hover:bg-black/5'
                      }`}
                    >
                      右移
                    </button>
                    <span className="min-w-[44px] text-center text-[11px] opacity-80">
                      {settings.offset_right_px}px
                    </span>
                    <button
                      type="button"
                      onClick={() =>
                        handleUpdateSettings({
                          offset_right_px: Math.min(900, settings.offset_right_px + 24),
                        })
                      }
                      className={`rounded border px-1.5 py-0.5 text-[11px] ${
                        isDark
                          ? 'border-white/15 bg-white/5 hover:bg-white/10'
                          : 'border-black/15 bg-white hover:bg-black/5'
                      }`}
                    >
                      左移
                    </button>
                  </div>
                </div>
              )}

              <label className="flex cursor-pointer items-center justify-between pt-0.5">
                <span className="opacity-80">关闭主窗保留任务栏驻留</span>
                <input
                  type="checkbox"
                  checked={settings.keep_running_on_close}
                  onChange={(e) =>
                    handleUpdateSettings({ keep_running_on_close: e.target.checked })
                  }
                  className="accent-[#2B6B68]"
                />
              </label>

              <label className="flex cursor-pointer items-center justify-between">
                <span className="opacity-80">开机自动启动</span>
                <input
                  type="checkbox"
                  checked={settings.auto_start}
                  onChange={(e) => handleUpdateSettings({ auto_start: e.target.checked })}
                  className="accent-[#2B6B68]"
                />
              </label>

              <div
                className={`flex items-center gap-1.5 border-t pt-2 ${
                  isDark ? 'border-white/10' : 'border-black/10'
                }`}
              >
                <button
                  type="button"
                  onClick={() => {
                    setExpanded(false);
                    setSettingsOpen(false);
                    void setTaskbarHubExpanded(false);
                    void showMainWindow();
                  }}
                  className={`flex-1 rounded-lg py-1 text-[11px] font-medium transition-colors ${
                    isDark
                      ? 'bg-[#2B6B68] text-white hover:bg-[#35827E]'
                      : 'bg-[#1D4E4C] text-white hover:bg-[#2B6B68]'
                  }`}
                >
                  打开主界面
                </button>
                <button
                  type="button"
                  onClick={() => void setTaskbarHubEnabled(false)}
                  className={`rounded-lg border px-2 py-1 text-[11px] font-medium transition-colors ${
                    isDark
                      ? 'border-white/15 hover:bg-white/10'
                      : 'border-black/15 hover:bg-black/5'
                  }`}
                >
                  关闭驻留
                </button>
                <button
                  type="button"
                  title="完全退出 LumenHID"
                  onClick={() => void exitApplication()}
                  className="inline-flex items-center gap-1 rounded-lg border border-rose-500/30 bg-rose-500/10 px-2 py-1 text-[11px] font-medium text-rose-500 transition-colors hover:bg-rose-500/20"
                >
                  <Power className="h-3 w-3" />
                  <span>退出</span>
                </button>
              </div>
            </div>
          )}

          {/* Device List (Clickable to jump straight into main app & device settings) */}
          <div
            className={`max-h-[240px] divide-y overflow-y-auto px-2 ${
              isDark ? 'divide-white/10' : 'divide-black/8'
            }`}
          >
            {sortedDevices.length === 0 ? (
              <div className="px-3 py-6 text-center text-xs opacity-70">
                暂未检测到外接键鼠或无线耳机，点击上方刷新重新扫描。
              </div>
            ) : (
              sortedDevices.map((dev) => {
                const level = getBatteryVisualLevel(dev.batteryPercent, dev.charging);
                const c = visualColors(level);
                const pct =
                  dev.batteryPercent !== null
                    ? `${dev.batteryPercent}%`
                    : dev.batterySource === 'wired' || dev.activeProtocol === 'usb'
                      ? '有线'
                      : '--';
                const barWidth =
                  dev.batteryPercent !== null
                    ? Math.max(4, Math.min(100, dev.batteryPercent))
                    : 100;
                const subText = `${PROTOCOL_BADGES[dev.activeProtocol]}${
                  dev.charging ? ' · 充电中' : ''
                }`;

                return (
                  <button
                    key={dev.id}
                    type="button"
                    onClick={() => handleJumpToDevice(dev)}
                    title={`点击进入 ${dev.name} 设置界面`}
                    className={`group flex w-full items-center justify-between gap-3 rounded-xl px-2.5 py-2.5 text-left transition-colors ${
                      isDark ? 'hover:bg-white/[0.06]' : 'hover:bg-black/[0.04]'
                    }`}
                  >
                    <div className="flex min-w-0 items-center gap-2.5">
                      <div
                        className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-lg ${
                          isDark
                            ? 'bg-white/[0.06] text-white/80'
                            : 'bg-black/[0.04] text-[#181C20]/80'
                        }`}
                      >
                        <DeviceIcon category={dev.category} className="h-4.5 w-4.5" />
                      </div>
                      <div className="min-w-0">
                        <div className="truncate text-xs font-semibold">{dev.name}</div>
                        <div className="mt-0.5 truncate text-[11px] opacity-65">{subText}</div>
                      </div>
                    </div>

                    <div className="flex shrink-0 items-center gap-2">
                      <div className="w-16 text-right">
                        <div
                          className="inline-flex items-center justify-end gap-0.5 font-mono text-sm font-bold tabular-nums"
                          style={{ color: c.text }}
                        >
                          {dev.charging && <Zap className="h-3 w-3 fill-current" />}
                          <span>{pct}</span>
                        </div>
                        <div
                          className={`mt-1 h-1.5 w-full overflow-hidden rounded-full ${
                            isDark ? 'bg-white/15' : 'bg-black/10'
                          }`}
                        >
                          <div
                            className="h-full rounded-full transition-all duration-300"
                            style={{ width: `${barWidth}%`, backgroundColor: c.bar }}
                          />
                        </div>
                      </div>
                      <ChevronRight className="h-3.5 w-3.5 opacity-30 transition-all group-hover:translate-x-0.5 group-hover:opacity-75" />
                    </div>
                  </button>
                );
              })
            )}
          </div>

          {/* Footer */}
          <div
            className={`flex items-center justify-between border-t px-4 py-2 text-[11px] opacity-70 ${
              isDark ? 'border-white/10' : 'border-black/10'
            }`}
          >
            <span className="font-mono tabular-nums">更新于 {updatedAt}</span>
            <span>点击设备直达调校 · 每 {settings.refresh_interval_secs} 秒</span>
          </div>

          {/* Downward Caret aligned directly over either the tray icon or floating capsule */}
          <div
            style={caretOffsetStyle}
            className={`absolute -bottom-1.5 h-3 w-3 rotate-45 border-r border-b ${
              isDark
                ? 'border-white/15 bg-[#1A1F26]/95'
                : 'border-white/80 bg-[#F6F8FA]/95'
            }`}
          />
        </div>
      )}

      {/* Optional Floating Capsule Button (rendered ONLY when user switches to 'capsule' mode) */}
      {!isTrayMode && (
        <button
          ref={capsuleRef}
          type="button"
          onClick={handleToggleCapsule}
          title={capsuleTitle}
          aria-label={capsuleTitle}
          aria-expanded={expanded}
          className="relative inline-flex h-[32px] shrink-0 items-center overflow-hidden rounded-full border px-2.5 text-xs font-semibold text-white shadow-md transition-colors hover:brightness-110 active:scale-[0.98]"
          style={{
            backgroundColor: isChargingFeatured
              ? '#15803D'
              : isLowAlert
                ? '#BE123C'
                : isDark
                  ? '#2B6B68'
                  : '#1D4E4C',
            borderColor: isChargingFeatured
              ? 'rgba(255, 255, 255, 0.34)'
              : 'rgba(255, 255, 255, 0.28)',
          }}
        >
          {isChargingFeatured && (
            <div className="pointer-events-none absolute inset-0 overflow-hidden rounded-full">
              <div className="lumen-capsule-shimmer-bar" />
            </div>
          )}
          <span className="relative z-10 inline-flex items-center">
            <span className={`lumen-charge-slot ${isChargingFeatured ? 'is-visible' : 'is-hidden'}`}>
              <ChargingMiniBatteryIcon />
            </span>
            <DeviceIcon
              category={featured?.category ?? 'mouse'}
              className="mr-1.5 h-3.5 w-3.5 shrink-0"
            />
            <span className="mr-1 font-mono tracking-tight tabular-nums">{capsuleText}</span>
            <ChevronUp
              className={`h-3 w-3 shrink-0 opacity-85 transition-transform duration-150 ${
                expanded ? 'rotate-180' : ''
              }`}
            />
          </span>
        </button>
      )}
    </div>
  );
}
