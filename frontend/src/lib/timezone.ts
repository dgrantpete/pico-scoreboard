/** `-360` → `"UTC−06:00"`. The minus is U+2212, to match the rest of the UI. */
export function formatOffset(minutes: number): string {
	const sign = minutes < 0 ? '−' : '+';
	const total = Math.abs(minutes);
	const hours = Math.floor(total / 60);
	const rest = total % 60;
	return `UTC${sign}${String(hours).padStart(2, '0')}:${String(rest).padStart(2, '0')}`;
}

/**
 * Every UTC offset IANA actually uses, for the manual-override picker.
 *
 * A list rather than a 15-minute sweep from −12:00 to +14:00: that would be
 * 105 entries, two thirds of which no place on earth uses, and the ones that
 * exist (Nepal's +05:45, the Chatham Islands' +12:45) are exactly the ones a
 * sweep at a coarser step would miss.
 *
 * It includes summer offsets as well as standard ones — Newfoundland's −02:30,
 * Chatham's +13:45 — because a manual override is a fixed offset, so somebody
 * overriding in a zone that observes DST needs to be able to pick whichever
 * half of the year they are in.
 */
export const OFFSET_CHOICES: number[] = [
	-720, -660, -600, -570, -540, -480, -420, -360, -300, -240, -210, -180, -150, -120, -60, 0, 60,
	120, 180, 210, 240, 270, 300, 330, 345, 360, 390, 420, 480, 525, 540, 570, 600, 630, 660, 720,
	765, 780, 825, 840
];
