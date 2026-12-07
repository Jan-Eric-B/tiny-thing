import { Channel, invoke } from '@tauri-apps/api/core';
import type { SaveOutcome, Settings, Status } from './types';

/**
 * Asks where to save, then saves the logs of the Tray app and of the Device as
 * one archive. Takes up to 5 seconds when the Device is connected but does not
 * answer.
 */
export function saveDiagnostics(): Promise<SaveOutcome> {
  return invoke<SaveOutcome>('save_diagnostics');
}

/** Whether the Tray app starts at login. */
export function autostart(): Promise<boolean> {
  return invoke<boolean>('autostart');
}

export function setAutostart(enabled: boolean): Promise<void> {
  return invoke<void>('set_autostart', { enabled });
}

export function settings(): Promise<Settings> {
  return invoke<Settings>('settings');
}

/** Saves the settings; resolves to what was saved, brought into range. */
export function setDeviceSettings(settings: Settings): Promise<Settings> {
  return invoke<Settings>('set_device_settings', { settings });
}

/** Applies the settings to the Device without saving them (a slider being dragged). */
export function previewDeviceSettings(settings: Settings): Promise<void> {
  return invoke<void>('preview_device_settings', { settings });
}

/**
 * Calls `onStatus` with the current status at once and with every change
 * after it. The command ends when the window closes.
 */
export function watchStatus(onStatus: (status: Status) => void): Promise<void> {
  const channel = new Channel<Status>();
  channel.onmessage = onStatus;
  return invoke<void>('watch_status', { onStatus: channel });
}
