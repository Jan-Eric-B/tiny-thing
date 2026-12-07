import type { SelfUpdateState, SelfUpdateStep } from './types';

/**
 * The page of the releases of TinyThing. It is the form the webview reports
 * for a clicked link, and the one the capability allows to open
 * (capabilities/settings.json).
 */
export const RELEASES_URL = 'https://github.com/Jan-Eric-B/tiny-thing/releases';

/** What a build that does not update itself tells; `releasesPage` is what links to RELEASES_URL. */
export const UNAVAILABLE_LEAD = 'This build of TinyThing does not update itself. To get updates, install TinyThing from its ';
export const RELEASES_PAGE = 'releases page';

const failedStep: Record<SelfUpdateStep, string> = {
  check: 'Could not check for updates',
  download: 'Could not download the update',
  install: 'Could not install the update',
};

/** The state in plain words, for the TinyThing updates section. */
export function selfUpdateLine(state: SelfUpdateState): string {
  switch (state.kind) {
    case 'unavailable':
      return `${UNAVAILABLE_LEAD}${RELEASES_PAGE}.`;
    case 'idle':
      return 'Not checked yet.';
    case 'checking':
      return 'Checking for updates...';
    case 'upToDate':
      return 'TinyThing is up to date.';
    case 'downloading':
      return `Downloading ${state.version} (${state.percent} %).`;
    case 'ready':
      return `${state.version} is ready.`;
    case 'installing':
      return `Installing ${state.version}. TinyThing restarts.`;
    case 'failed':
      return `${failedStep[state.step]}: ${state.message}`;
  }
}

/** Whether "Check now" does anything: not while a check, a download or an install is under way or an update waits. */
export function canCheckNow(state: SelfUpdateState): boolean {
  return state.kind === 'idle' || state.kind === 'upToDate' || state.kind === 'failed';
}
