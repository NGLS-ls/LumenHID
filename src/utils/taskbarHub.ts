import type { DeviceCategory, NavSection, PeripheralDevice } from '../types/peripheral';

export type BatteryVisualLevel = 'charging' | 'low' | 'warn' | 'good' | 'unknown';

export function categoryToNavSection(category: DeviceCategory): NavSection {
  if (category === 'mouse') return 'mouse';
  if (category === 'keyboard') return 'keyboard';
  return 'audio';
}

export function sortDevicesByBattery(devices: PeripheralDevice[]): PeripheralDevice[] {
  return [...devices].sort((a, b) => {
    const aHas = typeof a.batteryPercent === 'number';
    const bHas = typeof b.batteryPercent === 'number';
    if (aHas && bHas) {
      if (a.batteryPercent !== b.batteryPercent) {
        return (a.batteryPercent as number) - (b.batteryPercent as number);
      }
      if (a.charging !== b.charging) {
        return a.charging ? 1 : -1;
      }
      return a.name.localeCompare(b.name, 'zh-CN');
    }
    if (aHas !== bHas) return aHas ? -1 : 1;
    return a.name.localeCompare(b.name, 'zh-CN');
  });
}

export function pickFeaturedCapsuleDevice(
  devices: PeripheralDevice[],
  strategy: 'lowest' | 'carousel' | string,
  carouselIndex: number
): PeripheralDevice | null {
  if (devices.length === 0) return null;
  const batteryDevices = devices.filter((d) => typeof d.batteryPercent === 'number');
  const pool = batteryDevices.length > 0 ? batteryDevices : devices;
  if (strategy === 'carousel') {
    const safeIdx = Math.abs(Math.floor(carouselIndex)) % pool.length;
    return pool[safeIdx] ?? null;
  }
  return sortDevicesByBattery(pool)[0] ?? null;
}

export function getBatteryVisualLevel(
  percent: number | null,
  charging: boolean
): BatteryVisualLevel {
  if (charging) return 'charging';
  if (percent === null || Number.isNaN(percent)) return 'unknown';
  if (percent <= 20) return 'low';
  if (percent <= 40) return 'warn';
  return 'good';
}
