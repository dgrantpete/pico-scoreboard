import { picoApi, type TimezoneDocument } from '$lib/api';

/**
 * The device's timezone offset: the one in use, and the one set by hand.
 *
 * Nothing here is written unless a person changes it on the Time Zone card.
 * In particular this browser's own timezone is never sent: it would stay with
 * a scoreboard that is set up here and given away.
 */
function createTimezoneStore() {
	let document = $state<TimezoneDocument | null>(null);
	let isSaving = $state(false);
	let error = $state<string | null>(null);

	return {
		get document() {
			return document;
		},
		get isSaving() {
			return isSaving;
		},
		get error() {
			return error;
		},

		async load() {
			error = null;
			try {
				document = await picoApi.getTimezone();
			} catch (e) {
				error = e instanceof Error ? e.message : 'Failed to read the time zone';
			}
		},

		/** Set the manual override, or clear it with null. */
		async setManualOffset(minutes: number | null) {
			isSaving = true;
			error = null;
			try {
				document = await picoApi.setTimezone({ manual_offset_minutes: minutes });
			} catch (e) {
				error = e instanceof Error ? e.message : 'Failed to save the time zone';
			} finally {
				isSaving = false;
			}
		},

		clearError() {
			error = null;
		}
	};
}

export const timezoneStore = createTimezoneStore();
