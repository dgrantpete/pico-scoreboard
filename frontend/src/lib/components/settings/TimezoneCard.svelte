<script lang="ts">
	import { onMount } from "svelte";
	import { timezoneStore } from "$lib/stores/timezone.svelte";
	import { OFFSET_CHOICES, formatOffset } from "$lib/timezone";

	let manual = $derived(timezoneStore.document?.manual_offset_minutes ?? null);
	let inUse = $derived(timezoneStore.document?.effective_offset_minutes ?? null);

	onMount(() => {
		timezoneStore.load();
	});

	function toggleOverride() {
		// Switching on starts from what the device is already using, so that
		// the switch alone changes nothing on the display.
		timezoneStore.setManualOffset(manual === null ? (inUse ?? 0) : null);
	}
</script>

<section class="card">
	<header class="card-header">
		<h3 class="card-title">Time Zone</h3>
		<p class="card-description">
			Used for game start times on the pregame screen
		</p>
	</header>
	<div class="card-content">
		{#if timezoneStore.document !== null}
			<div class="field-group">
				<span class="label-text">In use now</span>
				<p class="hint">
					{#if manual !== null}
						{formatOffset(manual)}, set by hand.
					{:else if inUse !== null}
						{formatOffset(inUse)}, from this scoreboard's network location. It is
						checked every hour and follows daylight saving.
					{:else}
						Not known. The scoreboard looks it up from its network location when
						it is online, and leaves start times off while it has no answer.
					{/if}
				</p>
			</div>

			<hr class="separator" />

			<div class="row-between">
				<div class="label-group">
					<span class="label-text">Set the time zone by hand</span>
					<p class="text-sm text-muted">
						For when the network location gives the wrong answer. This is a fixed
						offset: it does not follow daylight saving, so where the clocks
						change it needs changing twice a year.
					</p>
				</div>
				<label class="switch">
					<input
						type="checkbox"
						checked={manual !== null}
						disabled={timezoneStore.isSaving}
						onchange={toggleOverride}
					/>
					<span class="switch-track"><span class="switch-thumb"></span></span>
				</label>
			</div>

			{#if manual !== null}
				<div class="field-group nested">
					<label for="manual-offset">Fixed UTC Offset</label>
					<select
						id="manual-offset"
						value={manual}
						disabled={timezoneStore.isSaving}
						onchange={(e) =>
							timezoneStore.setManualOffset(
								Number((e.currentTarget as HTMLSelectElement).value),
							)}
					>
						{#each OFFSET_CHOICES as minutes}
							<option value={minutes}>{formatOffset(minutes)}</option>
						{/each}
					</select>
					<p class="hint">Applies to the display immediately.</p>
				</div>
			{/if}
		{:else if timezoneStore.error === null}
			<p class="hint">
				Reading the device's time zone…
			</p>
		{/if}

		{#if timezoneStore.error}
			<div class="alert destructive" role="alert">
				<div class="row-between">
					<span>{timezoneStore.error}</span>
					{#if timezoneStore.document === null}
						<button class="btn ghost sm" onclick={() => timezoneStore.load()}>
							Retry
						</button>
					{:else}
						<button class="btn ghost sm" onclick={() => timezoneStore.clearError()}>
							Dismiss
						</button>
					{/if}
				</div>
			</div>
		{/if}
	</div>
</section>
