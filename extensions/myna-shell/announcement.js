// announcement.js - the daemon's `Announcement` property, read for the
// announcer. Pure: no shell imports, so a test can run it.
//
// The daemon owns what is said and how often (client/myna-desktop/src/
// activity.rs); this only decides whether the extension speaks it: a new
// `seq` once, never one already there when the extension started, and never
// a file job's, which Settings' own dialog speaks.

/**
 * @param {string} json - the property value, '' when absent.
 * @param {number|null} lastSeq - the `seq` last seen, null before any.
 * @returns {{seq: number, text: string|null}|null} null when nothing new;
 *     text is null when it is new but not for this announcer.
 */
export function nextAnnouncement(json, lastSeq) {
    if (!json)
        return null;
    let parsed;
    try {
        parsed = JSON.parse(json);
    } catch {
        return null;
    }
    if (!Number.isInteger(parsed?.seq) || typeof parsed.text !== 'string')
        return null;
    if (parsed.seq === lastSeq)
        return null;
    return {seq: parsed.seq, text: parsed.file || !parsed.text ? null : parsed.text};
}
