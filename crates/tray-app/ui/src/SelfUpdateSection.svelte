<!--
  The TinyThing updates section: the Tray app update as Rust words it
  (self_update/commands.rs), the "Check for updates" switch and the two
  commands. A failure goes to `report`, which shows it in the window's error
  line; `report(null)` clears that line.
-->
<script lang="ts">
  import { onMount } from 'svelte';
  import { checkNow, checkUpdates, installNow, setCheckUpdates, watchSelfUpdate } from './lib/api';
  import type { SelfUpdateView } from './lib/types';

  let { report }: { report: (failure: unknown) => void } = $props();

  let checksUpdates = $state<boolean | null>(null);
  let selfUpdate = $state<SelfUpdateView | null>(null);

  onMount(() => {
    checkUpdates().then((enabled) => (checksUpdates = enabled), report);
    watchSelfUpdate((next) => (selfUpdate = next)).catch(report);
  });

  async function changeCheckUpdates(event: Event & { currentTarget: HTMLInputElement }) {
    const box = event.currentTarget;
    const wanted = box.checked;
    report(null);
    try {
      await setCheckUpdates(wanted);
      checksUpdates = wanted;
    } catch (failure) {
      report(failure);
      // A choice that could not be saved still applies; show what the Tray app has.
      checksUpdates = await checkUpdates().catch(() => !wanted);
      box.checked = checksUpdates;
    }
  }

  /** Runs a command of the section; what it does shows in the state line. */
  async function askUpdate(command: () => Promise<void>) {
    report(null);
    try {
      await command();
    } catch (failure) {
      report(failure);
    }
  }
</script>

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

<style>
  h2 {
    font-size: 1.05rem;
    margin: 1.5rem 0 0.5rem;
  }
  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 0.25rem 1rem;
    margin: 0 0 0.75rem;
  }
  dt {
    color: GrayText;
  }
  dd {
    margin: 0;
  }
  .state {
    margin: 0.75rem 0 0;
    overflow-wrap: anywhere;
  }
  .check {
    display: flex;
    gap: 0.5rem;
    align-items: flex-start;
  }
  .hint {
    margin: 0.5rem 0 0;
    color: GrayText;
  }
  progress {
    display: block;
    width: 100%;
    margin-top: 0.5rem;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
  }
  button {
    margin-top: 0.75rem;
    padding: 0.35rem 0.9rem;
  }
</style>
