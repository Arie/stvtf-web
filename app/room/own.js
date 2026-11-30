// A viewer's own playback of a match, on the match's page: a room only they are in.
import { setClockRate } from "../core/core.js";
import { EVENTS_URL, openStream } from "../core/stream.js";
import { post } from "./home.js";

/** @typedef {{ send: (c: import("./playbar.js").Control) => Promise<unknown>; back: () => void; active: () => boolean }} OwnPlayback */
/** @typedef {Pick<ReturnType<typeof import("./playbar.js").playbar>, "state" | "at">} Bar Where playback is. */

// Started by their first control and theirs until they go back to the shared one.
/** @param {Bar} bar @param {() => void} toShared @returns {OwnPlayback} */
export function ownPlayback(bar, toShared) {
  /** @type {URL | null} */
  let page = null;
  /** @type {Promise<unknown> | null} */
  let starting = null;
  // How often the viewer went back: a playback asked for before that is not taken up once it starts.
  let backs = 0;
  /** @param {import("./playbar.js").Control} c */
  const send = async c => {
    // Again after each wait: a start that was not taken up leaves no page.
    while (starting) await starting;
    if (page) return post("control", c, page);
    const now = bar.state();
    const body = { at: c.seek ?? Math.round(bar.at()), speed: c.speed ?? now.speed, paused: c.paused ?? now.paused };
    const asked = backs;
    starting = post("rewind", body)
      .then(r => (r.ok ? r.json() : null))
      .then(r => {
        if (!r || asked !== backs) return;
        page = new URL(r.page, location.origin);
        openStream(new URL("events?overlay=1", page).href);
      })
      .catch(() => {})
      .finally(() => (starting = null));
    return starting;
  };
  const back = () => {
    backs++;
    page = null;
    setClockRate(1);
    openStream(EVENTS_URL);
    toShared();
  };
  return { send, back, active: () => page != null };
}
