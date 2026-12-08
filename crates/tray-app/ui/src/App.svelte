<script lang="ts">
  import { onMount, tick } from 'svelte';
  import {
    autostart,
    checkNow,
    checkUpdates,
    installNow,
    saveDiagnostics,
    setCheckUpdates,
    setAutostart,
    previewDeviceSettings,
    setDeviceSettings,
    settings as loadSettings,
    watchSelfUpdate,
    watchStatus,
  } from './lib/api';
  import {
    BRIGHTNESS,
    DIM_DELAY_MINUTES,
    SCREEN_OFF_DELAY_MINUTES,
    type Connection,
    type Guidance,
    type SaveOutcome,
    type SelfUpdateView,
    type Settings,
    type Status,
    wholeMinutes,
  } from './lib/types';

  const connectionText: Record<Connection, { name: string; detail: string }> = {
    noLink: { name: 'No link', detail: 'The computer sees no USB network connection to the Device.' },
    link: { name: 'Link', detail: 'The USB network connection is up, but no session is running yet.' },
    connected: { name: 'Connected', detail: 'The Tray app and the Device are exchanging data.' },
  };

  let status = $state<Status | null>(null);
  let settings = $state<Settings | null>(null);
  let startsAtLogin = $state<boolean | null>(null);
  let checksUpdates = $state<boolean | null>(null);
  let selfUpdate = $state<SelfUpdateView | null>(null);
  let error = $state<string | null>(null);
  let savingDiagnostics = $state(false);
  let saved = $state<SaveOutcome | null>(null);

  const connection = $derived(status ? connectionText[status.connection] : null);
  const deviceInfo = $derived<[string, string | null | undefined][]>([
    ['Device daemon version', status?.device.daemonVersion],
    ['Device app version', status?.device.appVersion],
    ['TinyThing OS version', status?.device.osVersion],
    ['Active Slot', status?.device.slot],
  ]);

  function describe(failure: unknown): string {
    return typeof failure === 'string' ? failure : failure instanceof Error ? failure.message : 'Something went wrong.';
  }

  onMount(() => {
    // Each part loads on its own, so one failure leaves the others working.
    watchStatus((next) => (status = next)).catch((failure) => (error = describe(failure)));
    loadSettings().then(
      (loaded) => (settings = loaded),
      (failure) => (error = describe(failure)),
    );
    autostart().then(
      (enabled) => (startsAtLogin = enabled),
      (failure) => (error = describe(failure)),
    );
    checkUpdates().then(
      (enabled) => (checksUpdates = enabled),
      (failure) => (error = describe(failure)),
    );
    watchSelfUpdate((next) => (selfUpdate = next)).catch((failure) => (error = describe(failure)));
  });

  async function changeCheckUpdates(event: Event & { currentTarget: HTMLInputElement }) {
    const box = event.currentTarget;
    const wanted = box.checked;
    error = null;
    try {
      await setCheckUpdates(wanted);
      checksUpdates = wanted;
    } catch (failure) {
      error = describe(failure);
      // A choice that could not be saved still applies; show what the Tray app has.
      checksUpdates = await checkUpdates().catch(() => !wanted);
      box.checked = checksUpdates;
    }
  }

  /** Runs a command of the update section; what it does shows in the state line. */
  async function askUpdate(command: () => Promise<void>) {
    error = null;
    try {
      await command();
    } catch (failure) {
      error = describe(failure);
    }
  }

  async function changeAutostart(event: Event & { currentTarget: HTMLInputElement }) {
    // `currentTarget` is null once the handler has awaited, so keep the box.
    const box = event.currentTarget;
    const wanted = box.checked;
    error = null;
    try {
      await setAutostart(wanted);
      startsAtLogin = wanted;
    } catch (failure) {
      error = describe(failure);
      // Show what the system really has.
      startsAtLogin = await autostart().catch(() => !wanted);
      box.checked = startsAtLogin;
    }
  }

  /** Asks where to save, then saves the diagnostics archive. */
  async function saveLogs() {
    savingDiagnostics = true;
    saved = null;
    error = null;
    try {
      saved = await saveDiagnostics();
    } catch (failure) {
      error = describe(failure);
    } finally {
      savingDiagnostics = false;
    }
  }

  /** The settings as they are sent, minutes whole and within range. */
  function snapshot(): Settings | null {
    if (!settings) return null;
    const sent = $state.snapshot(settings);
    sent.dimWhenIdle.afterMinutes = wholeMinutes(sent.dimWhenIdle.afterMinutes, DIM_DELAY_MINUTES);
    sent.screenOff.afterMinutes = wholeMinutes(sent.screenOff.afterMinutes, SCREEN_OFF_DELAY_MINUTES);
    return sent;
  }

  // The previews sent so far, one after the other, so none overtakes the
  // save that ends the drag.
  let previews: Promise<unknown> = Promise.resolve();

  /**
   * Applies the settings to the Device while a slider is dragged, without
   * saving (a slider reports a new value only when it moves a step). The Tray
   * app sends the Device only the latest of quick previews; `apply` on release
   * saves the final value.
   */
  function preview() {
    // After `tick`, the slider's binding has updated `settings`.
    previews = previews
      .then(tick)
      .then(() => {
        const sent = snapshot();
        return sent && previewDeviceSettings(sent);
      })
      .catch((failure) => (error = describe(failure)));
  }

  /**
   * Applies and saves the settings at once (on change: a checkbox, or a slider
   * let go). The Tray app answers with them in range.
   */
  async function apply() {
    // A checkbox's own binding may not have updated `settings` yet.
    await tick();
    await previews;
    const sent = snapshot();
    if (!sent) return;
    error = null;
    try {
      adoptCorrections(sent, await setDeviceSettings(sent));
    } catch (failure) {
      error = describe(failure);
    }
  }

  /**
   * Takes over the values the Tray app brought into range, and only those, so
   * a slider the user is already dragging again is not snapped back.
   */
  function adoptCorrections(sent: Settings, saved: Settings) {
    if (!settings) return;
    if (saved.brightnessPercent !== sent.brightnessPercent) {
      settings.brightnessPercent = saved.brightnessPercent;
    }
    if (saved.dimWhenIdle.afterMinutes !== sent.dimWhenIdle.afterMinutes) {
      settings.dimWhenIdle.afterMinutes = saved.dimWhenIdle.afterMinutes;
    }
    if (saved.dimWhenIdle.brightnessPercent !== sent.dimWhenIdle.brightnessPercent) {
      settings.dimWhenIdle.brightnessPercent = saved.dimWhenIdle.brightnessPercent;
    }
    if (saved.screenOff.afterMinutes !== sent.screenOff.afterMinutes) {
      settings.screenOff.afterMinutes = saved.screenOff.afterMinutes;
    }
  }
</script>

{#snippet guide(guidance: Guidance, withTitle = true)}
  <div class="guide">
    {#if withTitle}
      <h3>{guidance.title}</h3>
    {/if}
    {#each guidance.text as paragraph, index (index)}
      <p>{paragraph}</p>
    {/each}
    <ol>
      {#each guidance.steps as step, index (index)}
        <li>
          {step.text}
          {#if step.extra?.kind === 'link'}
            <a href={step.extra.value} target="_blank" rel="noopener noreferrer">{step.extra.value}</a>
          {:else if step.extra?.kind === 'code'}
            <pre><code>{step.extra.value}</code></pre>
          {/if}
        </li>
      {/each}
    </ol>
    {#each guidance.notes as note, index (index)}
      <p>{note}</p>
    {/each}
  </div>
{/snippet}

<main>
  <h1>TinyThing settings</h1>

  {#if error}
    <p class="error" role="alert">{error}</p>
  {/if}

  {#if status?.guidance}
    <section class="first-setup" aria-labelledby="first-setup-heading">
      <h2 id="first-setup-heading">First setup</h2>
      {@render guide(status.guidance)}
    </section>
  {:else if status?.notSeenHint}
    <details class="not-seen">
      <summary>{status.notSeenHint.title}</summary>
      {@render guide(status.notSeenHint, false)}
    </details>
  {/if}

  <section aria-labelledby="device-heading">
    <h2 id="device-heading">Device</h2>
    <p class="state" aria-live="polite">
      {#if connection}
        <strong>{connection.name}.</strong> {connection.detail}
      {:else}
        Reading the connection...
      {/if}
    </p>
    <dl>
      {#each deviceInfo as [label, value] (label)}
        <dt>{label}</dt>
        <dd class:unknown={!value}>{value ?? 'Not reported'}</dd>
      {/each}
      {#if status?.device.appUpdate}
        <dt>App update</dt>
        <dd>{status.device.appUpdate}</dd>
      {/if}
      {#if status?.device.osUpdate}
        <dt>OS update</dt>
        <dd>{status.device.osUpdate}</dd>
      {/if}
    </dl>
  </section>

  <section aria-labelledby="computer-heading">
    <h2 id="computer-heading">Computer</h2>
    <label class="check">
      <input type="checkbox" checked={startsAtLogin ?? false} disabled={startsAtLogin === null} onchange={changeAutostart} />
      Start TinyThing when I sign in
    </label>
  </section>

  <section class="updates" aria-labelledby="updates-heading">
    <h2 id="updates-heading">TinyThing updates</h2>
    {#if selfUpdate}
      <dl>
        <dt>Running version</dt>
        <dd>{selfUpdate.running}</dd>
      </dl>
      {#snippet line(view: SelfUpdateView)}
        <p class="state" aria-live="polite">
          {#if view.link}
            {@const at = view.line.indexOf(view.link.text)}
            {view.line.slice(0, at)}<a href={view.link.url} target="_blank" rel="noopener noreferrer"
              >{view.link.text}</a
            >{view.line.slice(at + view.link.text.length)}
          {:else}
            {view.line}
          {/if}
        </p>
      {/snippet}
      {#if selfUpdate.state.kind === 'unavailable'}
        {@render line(selfUpdate)}
      {:else}
        <label class="check">
          <input
            type="checkbox"
            checked={checksUpdates ?? false}
            disabled={checksUpdates === null}
            aria-describedby="check-updates-hint"
            onchange={changeCheckUpdates}
          />
          Check for updates
        </label>
        <p class="hint" id="check-updates-hint">
          Asks GitHub once a day for a newer version; sends nothing about you or your Device.
        </p>
        {@render line(selfUpdate)}
        {#if selfUpdate.state.kind === 'downloading'}
          <progress max="100" value={selfUpdate.state.percent} aria-label="Download of {selfUpdate.state.version}"></progress>
        {/if}
        <div class="actions">
          <button type="button" disabled={!selfUpdate.canCheckNow} onclick={() => askUpdate(checkNow)}>
            Check now
          </button>
          {#if selfUpdate.state.kind === 'ready'}
            <button
              type="button"
              disabled={!selfUpdate.state.canInstall}
              aria-describedby={selfUpdate.state.canInstall ? undefined : 'install-wait'}
              onclick={() => askUpdate(installNow)}
            >
              Install and restart
            </button>
          {/if}
        </div>
        {#if selfUpdate.state.kind === 'ready' && !selfUpdate.state.canInstall}
          <p class="hint" id="install-wait">Waits until the Device update is done.</p>
        {/if}
      {/if}
    {:else}
      <p class="state">Reading the update state...</p>
    {/if}
  </section>

  {#if settings}
    <section aria-labelledby="screen-heading">
      <h2 id="screen-heading">Device screen</h2>

      <div class="field">
        <label for="brightness">Brightness</label>
        <div class="slider">
          <input
            id="brightness"
            type="range"
            min={BRIGHTNESS.min}
            max={BRIGHTNESS.max}
            step={BRIGHTNESS.step}
            bind:value={settings.brightnessPercent}
            oninput={preview}
            onchange={apply}
          />
          <output for="brightness">{settings.brightnessPercent}%</output>
        </div>
      </div>

      <fieldset>
        <legend>Dim when idle</legend>
        <label class="check">
          <input type="checkbox" bind:checked={settings.dimWhenIdle.enabled} onchange={apply} />
          Dim the screen when nothing is playing and the Device is not used
        </label>
        <div class="field">
          <label for="dim-delay">Dim after (minutes)</label>
          <input
            id="dim-delay"
            type="number"
            min={DIM_DELAY_MINUTES.min}
            max={DIM_DELAY_MINUTES.max}
            step="1"
            disabled={!settings.dimWhenIdle.enabled}
            bind:value={settings.dimWhenIdle.afterMinutes}
            onchange={apply}
          />
        </div>
        <div class="field">
          <label for="dim-brightness">Dimmed brightness</label>
          <div class="slider">
            <input
              id="dim-brightness"
              type="range"
              min={BRIGHTNESS.min}
              max={settings.brightnessPercent}
              step={BRIGHTNESS.step}
              disabled={!settings.dimWhenIdle.enabled}
              bind:value={settings.dimWhenIdle.brightnessPercent}
              oninput={preview}
              onchange={apply}
            />
            <output for="dim-brightness">{settings.dimWhenIdle.brightnessPercent}%</output>
          </div>
        </div>
        <p class="hint">Any input on the Device, a song starting or the Device becoming Connected wakes the screen.</p>
      </fieldset>

      <fieldset>
        <legend>Screen off when not Connected</legend>
        <label class="check">
          <input type="checkbox" bind:checked={settings.screenOff.enabled} onchange={apply} />
          Turn the screen off when the Device is not Connected for a long time
        </label>
        <div class="field">
          <label for="screen-off-delay">Turn off after (minutes)</label>
          <input
            id="screen-off-delay"
            type="number"
            min={SCREEN_OFF_DELAY_MINUTES.min}
            max={SCREEN_OFF_DELAY_MINUTES.max}
            disabled={!settings.screenOff.enabled}
            bind:value={settings.screenOff.afterMinutes}
            onchange={apply}
          />
        </div>
        <p class="hint">The Device becoming Connected again or any input on it wakes the screen.</p>
      </fieldset>
    </section>
  {/if}

  <section aria-labelledby="diagnostics-heading">
    <h2 id="diagnostics-heading">Diagnostics</h2>
    <p class="hint">Saves the logs of the Tray app and of the Device as one archive, for troubleshooting.</p>
    <button type="button" onclick={saveLogs} disabled={savingDiagnostics}>
      {savingDiagnostics ? 'Saving...' : 'Save diagnostics...'}
    </button>
    <div class="result" aria-live="polite">
      {#if saved?.kind === 'saved'}
        <p>Saved to {saved.path}.</p>
        {#if saved.problems.length > 0}
          <ul class="problems">
            {#each saved.problems as problem (problem)}
              <li>{problem}</li>
            {/each}
          </ul>
          <p class="hint">The README in the archive says the same.</p>
        {/if}
      {/if}
    </div>
  </section>
</main>

<style>
  :global(:root) {
    color-scheme: light dark;
    font: 14px/1.45 system-ui, 'Segoe UI', sans-serif;
  }
  :global(body) {
    margin: 0;
    background: Canvas;
    color: CanvasText;
  }
  main {
    max-width: 30rem;
    margin: 0 auto;
    padding: 1rem 1.25rem 2rem;
  }
  h1 {
    font-size: 1.4rem;
    margin: 0 0 1rem;
  }
  h2 {
    font-size: 1.05rem;
    margin: 1.5rem 0 0.5rem;
  }
  .state {
    margin: 0 0 0.75rem;
  }
  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 0.25rem 1rem;
    margin: 0;
  }
  dt {
    color: GrayText;
  }
  dd {
    margin: 0;
  }
  dd.unknown {
    color: GrayText;
    font-style: italic;
  }
  .check {
    display: flex;
    gap: 0.5rem;
    align-items: flex-start;
  }
  .field {
    display: grid;
    gap: 0.25rem;
    margin: 0.75rem 0;
  }
  .slider {
    display: flex;
    gap: 0.75rem;
    align-items: center;
  }
  .slider input {
    flex: 1;
  }
  .slider output {
    min-width: 3em;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  input[type='number'] {
    width: 6rem;
    padding: 0.25rem 0.4rem;
  }
  fieldset {
    margin: 1rem 0 0;
    padding: 0.5rem 0.9rem 0.75rem;
    border: 1px solid GrayText;
    border-radius: 6px;
  }
  legend {
    padding: 0 0.3rem;
    font-weight: 600;
  }
  .hint {
    margin: 0.5rem 0 0;
    color: GrayText;
  }
  .first-setup {
    padding: 0 0.9rem 0.75rem;
    border: 2px solid Highlight;
    border-radius: 6px;
  }
  .guide h3 {
    font-size: 1rem;
    margin: 0 0 0.5rem;
  }
  .guide p {
    margin: 0.5rem 0;
  }
  .guide ol {
    margin: 0.5rem 0;
    padding-left: 1.4rem;
  }
  .guide li {
    margin: 0.4rem 0;
    overflow-wrap: anywhere;
  }
  .guide pre {
    margin: 0.3rem 0 0;
    padding: 0.4rem 0.6rem;
    border: 1px solid GrayText;
    border-radius: 4px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    user-select: all;
  }
  .guide code {
    font: 0.9em ui-monospace, 'Cascadia Mono', Consolas, monospace;
  }
  .not-seen {
    margin: 1rem 0 0;
  }
  .not-seen summary {
    cursor: pointer;
    font-weight: 600;
  }
  button {
    margin-top: 0.75rem;
    padding: 0.35rem 0.9rem;
  }
  .updates .state {
    margin: 0.75rem 0 0;
    overflow-wrap: anywhere;
  }
  .updates dl {
    margin: 0 0 0.75rem;
  }
  .updates progress {
    display: block;
    width: 100%;
    margin-top: 0.5rem;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
  }
  .result {
    margin: 0.5rem 0 0;
    overflow-wrap: anywhere;
  }
  .result p {
    margin: 0;
  }
  .problems {
    margin: 0.5rem 0 0;
    padding-left: 1.25rem;
  }
  .error {
    padding: 0.5rem 0.75rem;
    border: 1px solid currentColor;
    border-radius: 6px;
    color: #b00020;
  }
  @media (prefers-color-scheme: dark) {
    .error {
      color: #ff8a80;
    }
  }
  :global(:focus-visible) {
    outline: 2px solid Highlight;
    outline-offset: 2px;
  }
</style>
