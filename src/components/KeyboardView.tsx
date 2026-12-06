import { useState } from 'react';
import {
  History,
  Music,
  OctagonAlert,
  Power,
  RefreshCw,
  RotateCcw,
  ShieldCheck,
  Sparkles,
} from 'lucide-react';
import {
  BUILTIN_KEYBOARD_RGB_PRESETS,
  DEFAULT_KEYBOARD_RGB_CONFIG,
  KEYBOARD_75_ROWS,
} from '../data/seedDevices';
import type {
  AudioSourceInfo,
  KeyboardEngineStatus,
  KeyboardRgbCapabilities,
} from '../services/deviceBridge';
import type {
  KeyBinding,
  KeyboardConfig,
  KeyboardLayerId,
  KeyboardRgbConfig,
  MacroDefinition,
  PeripheralDevice,
} from '../types/peripheral';
import { validateActuation } from '../utils/deviceEngine';

interface KeyboardViewProps {
  device: PeripheralDevice | null;
  config: KeyboardConfig;
  macros: MacroDefinition[];
  engineStatus?: KeyboardEngineStatus | null;
  rgbCapabilities?: KeyboardRgbCapabilities | null;
  audioSources?: AudioSourceInfo[];
  onRefreshAudioSources?: () => void;
  onApplyRgb?: (next: KeyboardRgbConfig) => void;
  onResetRgbDefault?: () => void;
  onChange: (next: KeyboardConfig) => void;
  onReset: () => void;
  onToggleEngine?: (enabled: boolean) => void;
  onEmergencyStop?: () => void;
  onRollback?: () => void;
}

const LAYERS: { id: KeyboardLayerId; label: string }[] = [
  { id: 'base', label: '默认层 Base' },
  { id: 'fn1', label: '功能层 Fn1' },
  { id: 'game', label: '游戏层 Game' },
];

const KEYBOARD_QUICK_REMAPS: KeyBinding[] = [
  { type: 'key', value: 'ControlLeft', label: '左 Ctrl' },
  { type: 'key', value: 'Escape', label: 'Esc' },
  { type: 'key', value: 'F13', label: '功能键 F13' },
  { type: 'key', value: 'F14', label: '功能键 F14' },
  { type: 'media', value: 'MediaPlayPause', label: '播放 / 暂停' },
  { type: 'media', value: 'VolumeMute', label: '静音' },
  { type: 'media', value: 'VolumeUp', label: '音量 +' },
  { type: 'media', value: 'VolumeDown', label: '音量 -' },
  { type: 'disabled', value: 'None', label: '已禁用' },
];

export function KeyboardView({
  device,
  config,
  macros,
  engineStatus,
  rgbCapabilities,
  audioSources = [],
  onRefreshAudioSources,
  onApplyRgb,
  onResetRgbDefault,
  onChange,
  onReset,
  onToggleEngine,
  onEmergencyStop,
  onRollback,
}: KeyboardViewProps) {
  const [selectedKeyCode, setSelectedKeyCode] = useState<string>('CapsLock');
  const rgbCfg = config.rgbConfig ?? DEFAULT_KEYBOARD_RGB_CONFIG;

  const updateRgbConfig = (patch: Partial<KeyboardRgbConfig>) => {
    const nextRgb: KeyboardRgbConfig = { ...rgbCfg, ...patch };
    onChange({ ...config, rgbConfig: nextRgb });
    onApplyRgb?.(nextRgb);
  };

  const currentLayerMap = config.layerBindings[config.activeLayer] ?? {};
  const selectedKeyDef =
    KEYBOARD_75_ROWS.flat().find((k) => k.code === selectedKeyCode) ?? KEYBOARD_75_ROWS[0][0];
  const selectedBinding = currentLayerMap[selectedKeyCode];

  const handleAssignKey = (binding: KeyBinding | null) => {
    const nextLayer = { ...currentLayerMap };
    if (binding === null) {
      delete nextLayer[selectedKeyCode];
    } else {
      nextLayer[selectedKeyCode] = binding;
    }
    onChange({
      ...config,
      layerBindings: {
        ...config.layerBindings,
        [config.activeLayer]: nextLayer,
      },
    });
  };

  const handleActuationChange = (actuationMm: number, rtMm: number) => {
    const safe = validateActuation(actuationMm, rtMm);
    onChange({
      ...config,
      globalActuationMm: safe.actuationMm,
      rapidTriggerSensitivityMm: safe.rapidTriggerMm,
    });
  };

  const actuationPercent = (config.globalActuationMm / 4.0) * 100;

  return (
    <div className="space-y-6">
      {/* Header */}
      <div className="flex flex-col gap-3 sm:flex-row sm:items-end sm:justify-between">
        <div>
          <h1 className="text-2xl font-semibold tracking-tight text-[#181C20]">
            键盘布局与磁轴调校
          </h1>
          <p className="mt-1 flex flex-wrap items-center gap-2 text-xs text-[#586370]">
            <span>{device ? device.name : '未连接实体键盘（本地离线键位编辑）'}</span>
            {device && (
              <>
                <span aria-hidden="true">·</span>
                <span className="font-mono tabular-nums">
                  {device.vendorId}:{device.productId}
                </span>
                {device.batteryPercent !== null && (
                  <>
                    <span aria-hidden="true">·</span>
                    <span className="font-mono font-medium tabular-nums text-[#2B6B68]">
                      电量 {device.batteryPercent}%
                    </span>
                  </>
                )}
              </>
            )}
            <span aria-hidden="true">·</span>
            <span className="font-mono tabular-nums">触发行程 {config.globalActuationMm.toFixed(2)} mm</span>
            <span aria-hidden="true">·</span>
            <span>{config.rapidTriggerEnabled ? `RT ${config.rapidTriggerSensitivityMm.toFixed(2)} mm` : 'RT 关闭'}</span>
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {onRollback && (
            <button
              type="button"
              onClick={onRollback}
              className="inline-flex items-center gap-1.5 self-start rounded-lg border border-[#E5E9EE] bg-white px-3.5 py-2 text-xs font-medium text-[#181C20] hover:bg-[#F0F3F6] transition-colors whitespace-nowrap"
            >
              <History className="h-3.5 w-3.5 text-[#586370]" />
              <span>回滚上一版</span>
            </button>
          )}
          <button
            type="button"
            onClick={onReset}
            className="inline-flex items-center gap-1.5 self-start rounded-lg border border-[#E5E9EE] bg-white px-3.5 py-2 text-xs font-medium text-[#586370] hover:bg-[#F0F3F6] hover:text-[#181C20] transition-colors whitespace-nowrap"
          >
            <RotateCcw className="h-3.5 w-3.5" />
            <span>恢复默认键位</span>
          </button>
        </div>
      </div>

      {device?.protocolNote && (
        <div className="rounded-xl border border-[#DCE5E4] bg-[#F4F8F7] px-4 py-2.5 text-xs leading-relaxed text-[#1D4E4C]">
          {device.protocolNote}
        </div>
      )}

      {/* Windows User-Mode Soft Driver Engine Control Bar (Zero-Brick Safe) */}
      <section className="rounded-2xl border border-[#E5E9EE] bg-white p-4 sm:p-5">
        <div className="flex flex-col gap-3 lg:flex-row lg:items-center lg:justify-between">
          <div className="flex items-start gap-3">
            <div
              className={`mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-xl ${
                engineStatus?.panic_triggered
                  ? 'bg-[#FEE2E2] text-[#B91C1C]'
                  : engineStatus?.hook_installed
                    ? 'bg-[#EBF3F2] text-[#2B6B68]'
                    : 'bg-[#F0F3F6] text-[#586370]'
              }`}
            >
              <ShieldCheck className="h-4 w-4" />
            </div>
            <div>
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-sm font-semibold text-[#181C20]">
                  Windows 用户态键盘软驱动引擎（零 Flash 写入 / 永不变砖）
                </span>
                <span
                  className={`rounded-md px-2 py-0.5 font-mono text-[11px] font-medium ${
                    engineStatus?.panic_triggered
                      ? 'bg-[#FEE2E2] text-[#B91C1C]'
                      : engineStatus?.hook_installed
                        ? 'bg-[#EBF3F2] text-[#1D4E4C]'
                        : 'bg-[#F0F3F6] text-[#586370]'
                  }`}
                >
                  {engineStatus?.panic_triggered
                    ? '已熔断直通'
                    : engineStatus?.hook_installed
                      ? '钩子已实时接管'
                      : engineStatus?.engine_enabled === false || config.softDriverEnabled === false
                        ? '原厂直通暂停中'
                        : '待命（配置规则后自动启用）'}
                </span>
              </div>
              <p className="mt-1 text-xs text-[#586370]">
                全面支持蓝牙 / 2.4G / USB 任意键盘的改键、组合键、多媒体、宏、SOCD 急停与防抖。紧急恢复热键：
                <kbd className="mx-1 rounded border border-[#D3DAE2] bg-[#F7F8FA] px-1.5 py-0.5 font-mono text-[11px] text-[#181C20]">
                  Ctrl + Alt + Esc
                </kbd>
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {onToggleEngine && (
              <button
                type="button"
                onClick={() => {
                  const nextEnabled = !(engineStatus?.engine_enabled ?? config.softDriverEnabled ?? true);
                  onChange({ ...config, softDriverEnabled: nextEnabled });
                  onToggleEngine(nextEnabled);
                }}
                className={`inline-flex items-center gap-1.5 rounded-lg px-3.5 py-2 text-xs font-medium transition-colors whitespace-nowrap ${
                  (engineStatus?.engine_enabled ?? config.softDriverEnabled ?? true)
                    ? 'bg-[#2B6B68] text-white hover:bg-[#215452]'
                    : 'border border-[#E5E9EE] bg-[#F6F7F9] text-[#181C20] hover:bg-[#EEF1F4]'
                }`}
              >
                <Power className="h-3.5 w-3.5" />
                <span>
                  {(engineStatus?.engine_enabled ?? config.softDriverEnabled ?? true)
                    ? '软驱动运行中（点击暂停）'
                    : '恢复软驱动接管'}
                </span>
              </button>
            )}
            {onEmergencyStop && (
              <button
                type="button"
                onClick={onEmergencyStop}
                className="inline-flex items-center gap-1.5 rounded-lg border border-[#FECACA] bg-[#FEF2F2] px-3 py-2 text-xs font-medium text-[#B91C1C] hover:bg-[#FEE2E2] transition-colors whitespace-nowrap"
              >
                <OctagonAlert className="h-3.5 w-3.5" />
                <span>一键紧急熔断</span>
              </button>
            )}
          </div>
        </div>
      </section>

      {/* 75% Interactive Keymap Surface */}
      <section className="rounded-2xl border border-[#E5E9EE] bg-white p-5 sm:p-6">
        <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
          <div>
            <h2 className="text-sm font-semibold text-[#181C20]">75% 交互式按键定义</h2>
            <p className="mt-0.5 text-xs text-[#586370]">
              点选下方任意键帽，可独立配置三层映射、多媒体指令或一键绑定宏。
            </p>
          </div>

          <div
            role="tablist"
            aria-label="切换键盘配置层"
            className="inline-flex items-center gap-1 rounded-xl bg-[#EEF1F4] p-1 self-start"
          >
            {LAYERS.map((layer) => {
              const active = config.activeLayer === layer.id;
              return (
                <button
                  key={layer.id}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  onClick={() => onChange({ ...config, activeLayer: layer.id })}
                  className={`rounded-lg px-3 py-1.5 text-xs font-medium transition-all duration-150 whitespace-nowrap ${
                    active
                      ? 'bg-white text-[#181C20] shadow-xs'
                      : 'text-[#586370] hover:text-[#181C20]'
                  }`}
                >
                  {layer.label}
                </button>
              );
            })}
          </div>
        </div>

        {/* Minimalist anodized aluminum tray + keycap grid */}
        <div className="mt-5 overflow-x-auto pb-1">
          <div className="min-w-[740px] rounded-2xl border border-[#DCE2E8] bg-[#EEF1F4] p-3.5 space-y-1.5">
            {KEYBOARD_75_ROWS.map((row, rowIdx) => (
              <div key={rowIdx} className="flex gap-1.5">
                {row.map((keyDef) => {
                  const isSelected = keyDef.code === selectedKeyCode;
                  const remap = currentLayerMap[keyDef.code];
                  const isSocd =
                    config.socdEnabled &&
                    config.socdPairs.some((pair) => pair.includes(keyDef.code));
                  const flexGrow = keyDef.width ?? 1;

                  return (
                    <button
                      key={keyDef.code}
                      type="button"
                      onClick={() => setSelectedKeyCode(keyDef.code)}
                      style={{ flex: `${flexGrow} 1 0%` }}
                      aria-label={`按键 ${keyDef.label}${remap ? `，已映射为 ${remap.label}` : ''}`}
                      className={`relative flex h-12 flex-col items-start justify-between rounded-lg border px-2 py-1.5 text-left transition-all ${
                        isSelected
                          ? 'border-[#2B6B68] bg-[#2B6B68] text-white shadow-xs'
                          : remap
                            ? 'border-[#A7CEC9] bg-[#EBF3F2] text-[#1D4E4C] hover:border-[#2B6B68]'
                            : 'border-[#D7DFE7] bg-white text-[#181C20] hover:border-[#9EB0C0]'
                      }`}
                    >
                      <span className="text-[11px] font-medium leading-none">{keyDef.label}</span>
                      <span
                        className={`w-full truncate text-[10px] leading-none ${
                          isSelected
                            ? 'text-white/85'
                            : remap
                              ? 'text-[#2B6B68] font-medium'
                              : isSocd
                                ? 'text-[#2B6B68]'
                                : 'text-[#84909D]'
                        }`}
                      >
                        {remap ? remap.label : isSocd ? 'SOCD' : ''}
                      </span>
                    </button>
                  );
                })}
              </div>
            ))}
          </div>
        </div>

        {/* Selected Key Remap Inspector */}
        <div className="mt-5 grid grid-cols-1 gap-4 border-t border-[#EEF1F4] pt-5 lg:grid-cols-12">
          <div className="lg:col-span-4">
            <div className="text-xs text-[#84909D]">当前选中键位 ({config.activeLayer.toUpperCase()})</div>
            <div className="mt-1 flex items-baseline gap-2.5">
              <span className="font-mono text-lg font-semibold text-[#181C20]">
                {selectedKeyDef.label}
              </span>
              <span className="text-xs text-[#586370]">
                {selectedBinding ? `映射至：${selectedBinding.label}` : '保持原厂默认键值'}
              </span>
            </div>
            {selectedBinding && (
              <button
                type="button"
                onClick={() => handleAssignKey(null)}
                className="mt-2.5 rounded-lg border border-[#E5E9EE] px-3 py-1.5 text-xs font-medium text-[#586370] hover:bg-[#F0F3F6] hover:text-[#181C20]"
              >
                清除该键映射
              </button>
            )}
          </div>

          <div className="lg:col-span-8 space-y-3">
            <div>
              <div className="mb-1.5 text-[11px] text-[#84909D]">快速改键与多媒体</div>
              <div className="flex flex-wrap gap-1.5">
                {KEYBOARD_QUICK_REMAPS.map((item) => {
                  const active =
                    selectedBinding?.value === item.value && selectedBinding?.type === item.type;
                  return (
                    <button
                      key={`${item.type}-${item.value}`}
                      type="button"
                      onClick={() => handleAssignKey(item)}
                      className={`rounded-lg px-2.5 py-1.5 text-xs transition-colors whitespace-nowrap ${
                        active
                          ? 'bg-[#2B6B68] text-white'
                          : 'bg-[#F0F3F6] text-[#586370] hover:bg-[#E5E9EE] hover:text-[#181C20]'
                      }`}
                    >
                      {item.label}
                    </button>
                  );
                })}
              </div>
            </div>

            <div>
              <div className="mb-1.5 text-[11px] text-[#84909D]">绑定宏方案</div>
              <div className="flex flex-wrap gap-1.5">
                {macros.map((m) => {
                  const active =
                    selectedBinding?.type === 'macro' && selectedBinding.macroId === m.id;
                  return (
                    <button
                      key={m.id}
                      type="button"
                      onClick={() =>
                        handleAssignKey({
                          type: 'macro',
                          value: m.id,
                          label: `宏 · ${m.name}`,
                          macroId: m.id,
                        })
                      }
                      className={`rounded-lg px-2.5 py-1.5 text-xs transition-colors whitespace-nowrap ${
                        active
                          ? 'bg-[#2B6B68] text-white'
                          : 'bg-[#F0F3F6] text-[#181C20] hover:bg-[#EBF3F2] hover:text-[#1D4E4C]'
                      }`}
                    >
                      {m.name}
                    </button>
                  );
                })}
              </div>
            </div>
          </div>
        </div>
      </section>

      {/* Bottom 2-Column: Hall-Effect Actuation + Competitive & Ambient Controls */}
      <div className="grid grid-cols-1 gap-6 lg:grid-cols-12">
        <section className="rounded-2xl border border-[#E5E9EE] bg-white p-6 lg:col-span-7">
          <div className="flex items-center justify-between">
            <div>
              <h2 className="text-sm font-semibold text-[#181C20]">磁轴行程与 Rapid Trigger</h2>
              <p className="mt-0.5 text-xs text-[#586370]">
                精确控制霍尔传感器触发深度与动态抬起重置灵敏度。
              </p>
            </div>
            <button
              type="button"
              role="switch"
              aria-checked={config.rapidTriggerEnabled}
              onClick={() =>
                onChange({ ...config, rapidTriggerEnabled: !config.rapidTriggerEnabled })
              }
              className={`rounded-lg px-3 py-1.5 text-xs font-medium transition-colors whitespace-nowrap ${
                config.rapidTriggerEnabled
                  ? 'bg-[#2B6B68] text-white'
                  : 'bg-[#F0F3F6] text-[#586370]'
              }`}
            >
              RT {config.rapidTriggerEnabled ? '已开启' : '已关闭'}
            </button>
          </div>

          {device?.protocolSupport === 'soft-driver-safe' && (
            <div className="mt-3 rounded-xl border border-[#E5E9EE] bg-[#F7F8FA] px-3.5 py-2 text-[11px] leading-relaxed text-[#586370]">
              当前设备为传统机械轴键盘（无霍尔磁轴传感器），下方触发深度仅作本地预设记录；上方的改键、多层、宏、SOCD、锁 Win 与防抖已通过软驱动真实生效。
            </div>
          )}

          <div className="mt-5 grid grid-cols-1 gap-6 sm:grid-cols-12 items-center">
            {/* Minimalist vertical travel visualizer */}
            <div className="sm:col-span-4 flex flex-col items-center rounded-xl bg-[#F6F7F9] p-4">
              <div className="text-[11px] text-[#84909D]">总键程 4.00 mm</div>
              <div className="relative mt-3 h-32 w-14 rounded-lg border border-[#D3DAE2] bg-white overflow-hidden">
                <div
                  className="absolute inset-x-0 top-0 bg-[#EBF3F2] border-b-2 border-[#2B6B68] transition-all duration-150"
                  style={{ height: `${actuationPercent}%` }}
                />
                <span className="absolute bottom-1.5 inset-x-0 text-center font-mono text-[10px] tabular-nums text-[#586370]">
                  {config.globalActuationMm.toFixed(2)}mm
                </span>
              </div>
              <div className="mt-2 text-[11px] text-[#586370]">触发深度示意</div>
            </div>

            <div className="sm:col-span-8 space-y-5">
              <div>
                <div className="flex items-center justify-between text-xs">
                  <label htmlFor="kbd-actuation" className="font-medium text-[#181C20]">
                    全局触发点 (Actuation Point)
                  </label>
                  <span className="font-mono font-semibold tabular-nums text-[#2B6B68]">
                    {config.globalActuationMm.toFixed(2)} mm
                  </span>
                </div>
                <input
                  id="kbd-actuation"
                  type="range"
                  min={0.1}
                  max={4.0}
                  step={0.05}
                  value={config.globalActuationMm}
                  onChange={(e) =>
                    handleActuationChange(Number(e.target.value), config.rapidTriggerSensitivityMm)
                  }
                  className="lumen-slider mt-2 w-full"
                />
                <div className="mt-1 flex justify-between font-mono text-[11px] tabular-nums text-[#84909D]">
                  <span>0.10mm 极速</span>
                  <span>1.20mm 均衡</span>
                  <span>4.00mm 触底</span>
                </div>
              </div>

              <div className={config.rapidTriggerEnabled ? '' : 'opacity-50'}>
                <div className="flex items-center justify-between text-xs">
                  <label htmlFor="kbd-rt" className="font-medium text-[#181C20]">
                    Rapid Trigger 复位灵敏度
                  </label>
                  <span className="font-mono font-semibold tabular-nums text-[#2B6B68]">
                    {config.rapidTriggerSensitivityMm.toFixed(2)} mm
                  </span>
                </div>
                <input
                  id="kbd-rt"
                  type="range"
                  min={0.05}
                  max={Math.min(2.0, config.globalActuationMm)}
                  step={0.05}
                  disabled={!config.rapidTriggerEnabled}
                  value={config.rapidTriggerSensitivityMm}
                  onChange={(e) =>
                    handleActuationChange(config.globalActuationMm, Number(e.target.value))
                  }
                  className="lumen-slider mt-2 w-full"
                />
              </div>
            </div>
          </div>
        </section>

        <section className="rounded-2xl border border-[#E5E9EE] bg-white p-6 lg:col-span-5 space-y-5">
          <h2 className="text-sm font-semibold text-[#181C20]">竞技辅助与防抖控制</h2>

          <div className="space-y-2.5">
            {[
              {
                key: 'socdEnabled' as const,
                label: 'SOCD 优先响应 (A / D 急停)',
                desc: '同时按下反向移动键时优先响应后按按键',
              },
              {
                key: 'nkroEnabled' as const,
                label: '全键无冲 (NKRO)',
                desc: 'USB 与 2.4G 下支持任意多键同步触发',
              },
              {
                key: 'winKeyLocked' as const,
                label: '游戏模式禁用 Win 键',
                desc: '防止激烈操作时误触切出系统桌面',
              },
            ].map((item) => {
              const checked = config[item.key];
              return (
                <button
                  key={item.key}
                  type="button"
                  role="switch"
                  aria-checked={checked}
                  onClick={() => onChange({ ...config, [item.key]: !checked })}
                  className={`flex w-full items-center justify-between gap-3 rounded-xl border px-3.5 py-2.5 text-left transition-colors ${
                    checked
                      ? 'border-[#C4DCD9] bg-[#EBF3F2]/60'
                      : 'border-[#E5E9EE] bg-[#FAFBFD] hover:border-[#C9D3DC]'
                  }`}
                >
                  <div>
                    <div className="text-xs font-medium text-[#181C20]">{item.label}</div>
                    <div className="text-[11px] text-[#586370]">{item.desc}</div>
                  </div>
                  <span
                    className={`text-xs font-medium shrink-0 ${
                      checked ? 'text-[#1D4E4C]' : 'text-[#84909D]'
                    }`}
                  >
                    {checked ? '开启' : '关闭'}
                  </span>
                </button>
              );
            })}
          </div>

          <div className="border-t border-[#EEF1F4] pt-4 space-y-2">
            <div className="flex items-center justify-between text-xs">
              <label htmlFor="kbd-soft-debounce" className="font-medium text-[#181C20]">
                软件防抖滤波（消除老轴双击）
              </label>
              <span className="font-mono font-semibold tabular-nums text-[#2B6B68]">
                {config.softwareDebounceMs ?? 0} ms
              </span>
            </div>
            <input
              id="kbd-soft-debounce"
              type="range"
              min={0}
              max={25}
              step={1}
              value={config.softwareDebounceMs ?? 0}
              onChange={(e) =>
                onChange({ ...config, softwareDebounceMs: Number(e.target.value) })
              }
              className="lumen-slider w-full"
            />
          </div>

          {!rgbCapabilities?.available && rgbCapabilities?.reason && (
            <div className="border-t border-[#EEF1F4] pt-4">
              <div className="rounded-xl border border-[#E5E9EE] bg-[#FAFBFD] px-3.5 py-2.5 text-[11px] leading-relaxed text-[#586370]">
                <span className="font-medium text-[#181C20]">RGB 灯效探测：</span>
                {rgbCapabilities.reason}
              </div>
            </div>
          )}
        </section>
      </div>

      {/* Conditional Keyboard RGB Section: shown ONLY when physical keyboard exposes LampArray / QMK VIA */}
      {rgbCapabilities?.available && (
        <section className="rounded-2xl border border-[#C4DCD9] bg-white p-6 space-y-5">
          <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <div className="flex items-start gap-2.5">
              <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-xl bg-[#EBF3F2] text-[#2B6B68]">
                <Sparkles className="h-4 w-4" />
              </div>
              <div>
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="text-sm font-semibold text-[#181C20]">键盘 RGB 灯效与音频律动</h2>
                  <span className="rounded-md bg-[#EBF3F2] px-2 py-0.5 font-mono text-[11px] font-medium text-[#1D4E4C]">
                    {rgbCapabilities.protocol} · {rgbCapabilities.vendor_id}:{rgbCapabilities.product_id}
                  </span>
                </div>
                <p className="mt-0.5 text-xs text-[#586370]">{rgbCapabilities.reason}</p>
              </div>
            </div>

            {onResetRgbDefault && (
              <button
                type="button"
                onClick={onResetRgbDefault}
                className="inline-flex shrink-0 items-center gap-1.5 rounded-lg bg-[#2B6B68] px-3.5 py-2 text-xs font-medium text-white hover:bg-[#215452] transition-colors whitespace-nowrap"
              >
                <RotateCcw className="h-3.5 w-3.5" />
                <span>一键恢复出厂灯效</span>
              </button>
            )}
          </div>

          {/* 7 Built-in Keyboard RGB Presets */}
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
            {BUILTIN_KEYBOARD_RGB_PRESETS.map((preset) => {
              const active = rgbCfg.presetId === preset.id;
              const swatch =
                preset.mode === 'rainbow-wave'
                  ? 'linear-gradient(135deg, #F43F5E, #10B981, #38BDF8, #A855F7)'
                  : preset.mode === 'audio-reactive' || preset.mode === 'cyber-gradient'
                    ? `linear-gradient(135deg, ${preset.primaryColor}, ${preset.secondaryColor})`
                    : preset.primaryColor;
              return (
                <button
                  key={preset.id}
                  type="button"
                  onClick={() =>
                    updateRgbConfig({
                      presetId: preset.id,
                      mode: preset.mode,
                      primaryColor: preset.primaryColor,
                      secondaryColor: preset.secondaryColor,
                      brightness: preset.brightness,
                      speed: preset.speed,
                    })
                  }
                  className={`flex flex-col justify-between rounded-xl border p-3.5 text-left transition-all ${
                    active
                      ? 'border-[#2B6B68] bg-[#EBF3F2]/60 ring-1 ring-[#2B6B68]'
                      : 'border-[#E5E9EE] bg-[#FAFBFD] hover:border-[#CBD3DC] hover:bg-white'
                  }`}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="flex items-center gap-1.5 text-xs font-semibold text-[#181C20]">
                      {preset.mode === 'audio-reactive' && (
                        <Music className="h-3.5 w-3.5 text-[#2B6B68]" />
                      )}
                      {preset.name}
                    </span>
                    <span
                      className="h-4 w-4 shrink-0 rounded-full border border-black/10"
                      style={{ background: swatch }}
                    />
                  </div>
                  <p className="mt-2 text-[11px] leading-relaxed text-[#586370]">
                    {preset.description}
                  </p>
                </button>
              );
            })}
          </div>

          {/* Audio Source Picker for Sound Reactive Mode */}
          {rgbCfg.mode === 'audio-reactive' && (
            <div className="rounded-xl border border-[#C4DCD9] bg-[#F4F8F7] p-4 space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2 text-xs font-semibold text-[#1D4E4C]">
                  <Music className="h-4 w-4" />
                  <span>随系统声音律动 · 主动选择监听音源</span>
                </div>
                {onRefreshAudioSources && (
                  <button
                    type="button"
                    onClick={onRefreshAudioSources}
                    className="inline-flex items-center gap-1 rounded-lg border border-[#C4DCD9] bg-white px-2.5 py-1 text-[11px] font-medium text-[#1D4E4C] hover:bg-[#EBF3F2]"
                  >
                    <RefreshCw className="h-3 w-3" />
                    <span>刷新音源列表</span>
                  </button>
                )}
              </div>

              <div className="grid grid-cols-1 gap-4 sm:grid-cols-12 items-center">
                <div className="sm:col-span-7">
                  <label htmlFor="kb-audio-source" className="mb-1 block text-[11px] text-[#586370]">
                    选择系统输出或麦克风音源
                  </label>
                  <select
                    id="kb-audio-source"
                    value={rgbCfg.audioSourceId ?? ''}
                    onChange={(e) =>
                      updateRgbConfig({ audioSourceId: e.target.value || null })
                    }
                    className="w-full rounded-lg border border-[#C4DCD9] bg-white px-3 py-2 text-xs text-[#181C20] focus:border-[#2B6B68] focus:outline-none"
                  >
                    <option value="">跟随 Windows 默认播放设备（推荐）</option>
                    {audioSources.map((src) => (
                      <option key={src.id} value={src.id}>
                        [{src.direction === 'output' ? '输出' : '输入'}] {src.name}
                        {src.is_default ? '（默认）' : ''}
                      </option>
                    ))}
                  </select>
                </div>

                <div className="sm:col-span-5">
                  <div className="mb-1 flex items-center justify-between text-[11px]">
                    <span className="text-[#586370]">律动灵敏度</span>
                    <span className="font-mono font-medium text-[#1D4E4C]">
                      {rgbCfg.audioSensitivity}%
                    </span>
                  </div>
                  <input
                    type="range"
                    min={20}
                    max={100}
                    step={5}
                    value={rgbCfg.audioSensitivity}
                    onChange={(e) =>
                      updateRgbConfig({ audioSensitivity: Number(e.target.value) })
                    }
                    className="lumen-slider w-full"
                  />
                </div>
              </div>
            </div>
          )}

          {/* Colors, Brightness & Speed */}
          <div className="grid grid-cols-1 gap-4 border-t border-[#EEF1F4] pt-4 sm:grid-cols-4">
            <div className="flex items-center justify-between rounded-xl border border-[#E5E9EE] px-3 py-2">
              <span className="text-xs text-[#181C20]">
                {rgbCfg.mode === 'audio-reactive' ? '低电平底色' : '主灯效色'}
              </span>
              <input
                type="color"
                value={rgbCfg.primaryColor}
                onChange={(e) =>
                  updateRgbConfig({ presetId: 'custom', primaryColor: e.target.value })
                }
                className="h-7 w-8 cursor-pointer rounded border border-[#E5E9EE] bg-white p-0.5"
              />
            </div>

            <div className="flex items-center justify-between rounded-xl border border-[#E5E9EE] px-3 py-2">
              <span className="text-xs text-[#181C20]">
                {rgbCfg.mode === 'audio-reactive' ? '峰值律动色' : '辅助渐变色'}
              </span>
              <input
                type="color"
                value={rgbCfg.secondaryColor}
                onChange={(e) =>
                  updateRgbConfig({ presetId: 'custom', secondaryColor: e.target.value })
                }
                className="h-7 w-8 cursor-pointer rounded border border-[#E5E9EE] bg-white p-0.5"
              />
            </div>

            <div className="rounded-xl border border-[#E5E9EE] px-3 py-2">
              <div className="flex items-center justify-between text-[11px]">
                <span className="text-[#586370]">背光亮度</span>
                <span className="font-mono text-[#2B6B68]">{rgbCfg.brightness}%</span>
              </div>
              <input
                type="range"
                min={10}
                max={100}
                step={5}
                value={rgbCfg.brightness}
                onChange={(e) =>
                  updateRgbConfig({ presetId: 'custom', brightness: Number(e.target.value) })
                }
                className="lumen-slider mt-1 w-full"
              />
            </div>

            <div className="rounded-xl border border-[#E5E9EE] px-3 py-2">
              <div className="flex items-center justify-between text-[11px]">
                <span className="text-[#586370]">动画速率</span>
                <span className="font-mono text-[#586370]">{rgbCfg.speed}%</span>
              </div>
              <input
                type="range"
                min={10}
                max={100}
                step={5}
                value={rgbCfg.speed}
                onChange={(e) =>
                  updateRgbConfig({ presetId: 'custom', speed: Number(e.target.value) })
                }
                className="lumen-slider mt-1 w-full"
              />
            </div>
          </div>
        </section>
      )}
    </div>
  );
}
