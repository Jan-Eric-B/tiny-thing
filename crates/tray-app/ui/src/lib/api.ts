import { Channel, invoke } from '@tauri-apps/api/core';
import type { SaveOutcome, SelfUpdateView, Settings, Status } from './types';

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

/** Whether the Tray app checks for updates of itself (on start and once a day). */
export function checkUpdates(): Promise<boolean> {
  return invoke<boolean>('check_updates');
}

/** Turns the update checks on or off. Rejects when the choice could not be saved (it still applies until the Tray app quits). */
export function setCheckUpdates(enabled: boolean): Promise<void> {
  return invoke<void>('set_check_updates', { enabled });
}

/**
 * Calls `onUpdate` with where the Tray app's own update stands at once and
 * with every change after it. The command ends when the window closes.
 */
export function watchSelfUpdate(onUpdate: (view: SelfUpdateView) => void): Promise<void> {
  const channel = new Channel<SelfUpdateView>();
  channel.onmessage = onUpdate;
  return invoke<void>('watch_self_update', { onUpdate: channel });
}

/** Asks for a newer version now (works with the checks off too); what it finds shows in `watchSelfUpdate`. */
export function checkNow(): Promise<void> {
  return invoke<void>('check_now');
}

/** Installs the downloaded update; the Tray app ends and the installer starts it again. */
export function installNow(): Promise<void> {
  return invoke<void>('install_now');
}
