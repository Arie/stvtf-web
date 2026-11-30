import assert from "node:assert/strict";
import { test } from "node:test";
import { ownPlayback } from "../../app/room/own.js";

// A page whose rewind is answered when the test says, and the streams it opens.
function page() {
  /** @type {string[]} */
  const streams = [];
  /** @type {(() => void)[]} */
  const answers = [];
  globalThis.EventSource = class {
    constructor(url) {
      streams.push(new URL(url).pathname);
    }
    close() {}
  };
  globalThis.fetch = (url, o) =>
    new Promise(resolve => {
      const answer = () => resolve({ ok: true, json: async () => ({ page: "http://stv.test/r/own/" }) });
      if (o?.method === "POST" && String(url).endsWith("rewind")) answers.push(answer);
      else answer();
    });
  const own = ownPlayback({ state: () => ({ speed: 1, paused: false }), at: () => 0 }, () => {});
  return { own, streams, answers };
}

test("a seek gives the viewer a playback of their own", async () => {
  const { own, streams, answers } = page();
  const sent = own.send({ seek: 5000 });
  answers[0]();
  await sent;
  assert.equal(own.active(), true);
  assert.equal(streams.at(-1), "/r/own/events");
});

test("Live pressed while one's own playback starts stays at live", async () => {
  const { own, streams, answers } = page();
  const sent = own.send({ seek: 5000 });
  own.back();
  answers[0]();
  await sent;
  assert.equal(own.active(), false);
  assert.equal(streams.at(-1), "/events", "the shared stream");
  // The next seek starts another.
  const again = own.send({ seek: 5000 });
  await Promise.resolve();
  answers[1]();
  await again;
  assert.equal(own.active(), true);
});

test("seeks waiting on a start Live set aside start one playback between them", async () => {
  const { own, streams, answers } = page();
  const first = own.send({ seek: 1000 });
  own.back();
  const later = [own.send({ seek: 2000 }), own.send({ seek: 3000 }), own.send({ seek: 4000 })];
  answers[0]();
  await first;
  await new Promise(r => setTimeout(r, 20));
  for (const answer of answers.slice(1)) answer();
  await Promise.all(later);
  assert.equal(answers.length, 2, "one rewind for the seek Live set aside, one for those after");
  assert.equal(own.active(), true);
  assert.equal(streams.filter(s => s === "/r/own/events").length, 1);
});
