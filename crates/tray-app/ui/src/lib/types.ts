// The data of the Tauri commands. They mirror the Rust types in
// crates/tray-app/src/views.rs (serde, camelCase).

export type Connection = 'noLink' | 'link' | 'connected';

/** What the Device reported about itself; null until known. */
export interface DeviceInfo {
  daemonVersion: string | null;
  appVersion: string | null;
  /** The TinyThing OS version and the kind of image ("0.2.0, dev image"). */
  osVersion: string | null;
  /** The Slot the Device booted from. */
  slot: string | null;
  /** What to say about the last App update when it failed ("App update to 0.3.0 failed, kept 0.2.0"); null when nothing. */
  appUpdate: string | null;
  /** What to say about the last OS update when it failed ("OS update to 0.3.0 failed (did not start three times), kept 0.2.0"); null when nothing. */
  osUpdate: string | null;
}

/**
 * What goes with a step: `code` is a command or address to select and copy,
 * `link` a web page that opens in the browser.
 */
export type StepExtra = { kind: 'code'; value: string } | { kind: 'link'; value: string };

/** One numbered step of a guidance. */
export interface GuidanceStep {
  text: string;
  extra: StepExtra | null;
}

/**
 * What to do about the Car Thing that is plugged in, in the Tray app's words:
 * paragraphs, then numbered steps, then closing paragraphs.
 */
export interface Guidance {
  kind: 'enterRecoveryMode' | 'flash';
  title: string;
  text: string[];
  steps: GuidanceStep[];
  notes: string[];
}

export interface Status {
  connection: Connection;
  device: DeviceInfo;
  /** What the plugged-in Car Thing calls for; null when nothing. */
  guidance: Guidance | null;
  /** Shown while no Car Thing is seen and there is no guidance (stock firmware is invisible on USB). */
  notSeenHint: Guidance | null;
}

/**
 * What Save diagnostics did. `problems` says what is missing from the archive
 * (the Device's logs when it could not be asked, the Tray app's when it writes
 * no log files, a file that could not be read), each as a sentence; empty when
 * the archive is complete.
 */
export type SaveOutcome = { kind: 'saved'; path: string; problems: string[] } | { kind: 'cancelled' };

/** Which part of the Tray app update failed. */
export type SelfUpdateStep = 'check' | 'download' | 'install';

/**
 * Where the Tray app update stands (self_update/commands.rs).
 * `unavailable`: this build does not update itself. `idle`: checks are off
 * and nothing was asked. `ready.canInstall` is false while a Device update is
 * being sent.
 */
export type SelfUpdateState =
  | { kind: 'unavailable' }
  | { kind: 'idle' }
  | { kind: 'checking' }
  | { kind: 'upToDate' }
  | { kind: 'downloading'; version: string; percent: number }
  | { kind: 'ready'; version: string; canInstall: boolean }
  | { kind: 'installing'; version: string }
  | { kind: 'failed'; step: SelfUpdateStep; message: string };

/** A link inside a line of text: `text` is the part of the line that opens `url`. */
export interface Link {
  text: string;
  url: string;
}

/**
 * The Tray app update as the Settings window shows it, worded in Rust
 * (self_update/commands.rs): `line` says the state, `link` is a part of it,
 * `canCheckNow` says whether "Check now" would start a check.
 */
export interface SelfUpdateView {
  /** The running version of the Tray app. */
  running: string;
  state: SelfUpdateState;
  line: string;
  link: Link | null;
  canCheckNow: boolean;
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
