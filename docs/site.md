# Behind a site

Behind a site like serveme.tf, which signs users in and decides what they may watch:
`--public --behind-proxy --base-path /live`, and `STVTF_TOKEN_KEY` (64 hex digits) shared with the site.

## Tokens

All tokens are AES-256-GCM, `base64url(12-byte nonce | ciphertext | tag)` of a JSON object with
`exp`. Start tokens may add `"reservation"`, linking the match to the site's reservation. A start token
does not list, a list token starts nothing.

| token                                            |                                                                                                    |
| ------------------------------------------------ | -------------------------------------------------------------------------------------------------- |
| `{"connect", "owner", "exp"}`                    | `/start?t=TOKEN` starts or joins that match. `owner` (Steam id or null) is logged, limits nothing. |
| `{"demo": <id>, "owner", "exp"}`                 | plays that [demos.tf](https://demos.tf) demo, see below                                            |
| `{"list": true, "exp"}`                          | `GET /matches` with `Authorization: Bearer TOKEN`                                                  |
| `{"signin": {"uid", "name", "streamer"}, "exp"}` | sign-in, see below                                                                                 |

The site seals these with the shared key itself, as it opens the two stv.tf makes for it: the
one that asks who a Discord user is (`{"link", "exp"}`) and the one that asks for league names
(`{"league": true, "exp"}`). What only stv.tf seals and opens has keys of its own, derived from
the shared one with HKDF-SHA256 (no salt; `info` is `stv.tf user cookie v1` for the `stvtf_user`
cookie, `stv.tf stored files v1` for the files in `--sessions`): a token is no cookie and no
file, and the other way round. Cookies and files sealed with the shared key, from before the
keys were derived, still open.

With a key set, matches start from start links, and from the front page (`/`: a connect string,
a demos.tf link or an upload) for whoever is signed in, as theirs. The SourceTV password is never
readable in a URL.

`--home URL` is the site: where people sign in, and where an ended demo's link leads.

## `/matches`

`{"matches": [...]}`, per match: id (link `/w/<id>/`), reservation, demo, owner, server address
(never the password), map, hostname, round state and clocks, score, players with team and class,
viewers now, at most and in all, seconds watched, seconds since the latest snapshot.

## demos.tf demos

Fetched to disk (many at a time; only from demos.tf's own hosts over https, a redirect to
anywhere else is not followed, and a download takes 30 minutes at most) and decoded (one at a time: it holds the file in memory) to
stvtf output packed with zstd; the page says how far that is (`downloading 40%`, `decoding`). With
`--sessions` the output is kept there as `demo-<id>.zst` (one kept gzipped before, `demo-<id>.gz`,
still plays; and the file as `demo-<id>.dem`, where relays play it), so the next to open the
demo waits for neither. Beside it goes `demo-<id>.idx` once the output was read for its timeline:
what reading every line found out (each line's play time, the match's state every 10 s, the
marks), so the next time the timeline is there in under a second instead of after parsing it all
again. They are kept for a month since last played,
and 10 GB of them at most (`STVTF_DEMOS_GB`: 5 in au and sea, whose disks are small; the
longest unplayed go first). Plays once at
game speed, holding still while unwatched; everyone who opens it watches together. Ends like a
live match, 3 minutes after its last viewer; not picked up after a restart. Counts towards
`--max-matches`. Page: `/w/d<id>/`. Once ended, that link plays it again
for whoever is signed in (others sign in first), from its `?t=` if it has one.

## Uploaded demos

The front page takes a `.dem` (512 MB at most; or a `.zip` with one in it, or a `.gz`,
unpacked to no more than that, whatever it says of itself) from whoever is signed in (where nobody
signs in, from anyone) and plays it as a match of its own at `/w/demo/<id>/` (a player's own at
`/w/pov/<id>/`), where a room is opened on it like on any other. A `SourceTV` demo, or a player's own: that one has only what
that player's game was sent, so players out of their sight stand where they were last seen, and
TF2 in its room watches as that player. The same file sent again, by anyone, is the one kept:
its id is from its SHA-256, which is kept with it, so another file made to get the same id does
not pass for it (the demo then gets its next id).

Kept as a demos.tf demo is (30 days since last played, within the same budget), and one of one
person: another takes its place.
While it is kept its link plays it again.

It is sent in parts of 32 MB at most (Cloudflare takes no more in a request): `POST /upload`
`{"size"}` gives `{"id", "part"}`; `PUT /upload/<id>?at=<bytes so far>` adds a part (`409` with
the bytes there are, when that is not where it goes on: a part whose answer was lost is not
added twice); `POST /upload/<id>` `{"name"}` gives `{"page"}`. One not finished within the hour
is dropped. A part is checked before its body is read and written as it comes, one part of an
upload at a time (another waits its turn) and of 8 uploads at most; one that stalls for 15 s or
does not all come is taken off again.

## Matches with comms

`GET /comms` (Recordings, in the front page's menu for whoever is signed in) lists the matches
whose [demos with comms](rooms.md#maps) are kept, the latest first, 50 a page (`?page=N`, from
0), each with its day, its maps and the names of those in it, linking to its page (`/w/<id>/`),
which lists the demos while they are kept.

Someone signed in is listed the matches they started, and no others. A match nobody is known to
have started (kept before that was written down) is listed for those who talked in it (a voice
that was no player's counts once it is said whose it is). The others who played in a match are
never listed it, as the comms may be the other team's. The site's streamers are listed every
match; where nobody signs in, so is anyone.
`?q=` looks among them for a name or a map (any part, any case), or for a player who started
it, played in it or talked in it, by Steam id as people write them (`[U:1:N]`, `STEAM_0:Y:Z`,
the 64-bit number, a profile link).

## Sign-in

From a room ("Sign in with serveme"): `/signin?return=PATH` → the site's
`/stv/sign_in?return=PATH` → `/signed_in?t=TOKEN&return=PATH`. The user is kept in a sealed
`stvtf_user` cookie for 30 days; `/signout` drops it. Signed in, a person is their Steam id in
rooms (admin rights follow them to any device) with the site's name, linking to their Steam
profile. Streamers may make themselves admin in any room.

## Voice bot

`/discord` says how the voice bot is brought into a Discord server and a match, with the link that
adds it (`STVTF_VOICE_BOT`; not found without). `/mumble` says the same for Mumble, and lists the certificates the voice bot signs in to Mumble servers by (name and SHA-1), for
a server's admins to know it by or register; `/mumble.json` is the same for a script (`name`,
`sha1`, `sha256`): `app/mumble.json`, written from the certificates when those change; the page lists it.

## Headers

Every answer has `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin` (a match's
or room's link is all it takes to watch, so no other site is told it) and a
`Content-Security-Policy`:

```
default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; style-src-elem 'self';
img-src 'self' data:; object-src 'none'; base-uri 'self'; form-action 'self'
```

Pages load only stv.tf's own files and run no inline script. `style` attributes are allowed
(the feed and the HUD write them), `<style>` elements are not; `data:` pictures are icons in the
CSS and camera snapshots. A page that needs a file from elsewhere needs it named here
(`src/web/secure.rs`): the browser test fails on anything the policy refuses.

With `STVTF_TOKEN_KEY` (a site with https in front) answers also have
`Strict-Transport-Security: max-age=2592000` (30 days), and cookies are `Secure`.

Which pages other sites may frame: [embedding](embedding.md#iframe).
