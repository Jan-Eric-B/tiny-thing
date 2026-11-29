// The data of the Tauri commands. They mirror the Rust types in
// crates/tray-app/src/views.rs (serde, camelCase).

export type Connection = 'noLink' | 'link' | 'connected';

/** What the Device reported about itself; null until known. */
export interface DeviceInfo {
  daemonVersion: string | null;
  appVersion: string | null;
  osVersion: string | null;
  /** The Slot the Device booted from. */
  slot: string | null;
}

export interface Status {
  connection: Connection;
  device: DeviceInfo;
}

export interface DimWhenIdle {
  enabled: boolean;
  afterMinutes: number;
  brightnessPercent: number;
}

export interface ScreenOff {
  enabled: boolean;
  afterMinutes: number;
}

export interface Settings {
  brightnessPercent: number;
  dimWhenIdle: DimWhenIdle;
  screenOff: ScreenOff;
}

// The ranges the Rust side enforces (views.rs).
export const BRIGHTNESS = { min: 10, max: 100, step: 5 } as const;
export const DIM_DELAY_MINUTES = { min: 1, max: 60 } as const;
export const SCREEN_OFF_DELAY_MINUTES = { min: 5, max: 240 } as const;

/** A whole number of minutes within `range`; the lowest when `value` is empty or invalid. */
export function wholeMinutes(value: number | null, range: { min: number; max: number }): number {
  if (value === null || !Number.isFinite(value)) return range.min;
  return Math.min(range.max, Math.max(range.min, Math.round(value)));
}
