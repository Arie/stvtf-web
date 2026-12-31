# Rooms

A room is a match watched together under control. Watch together on a match page (live, demos.tf
demo, `--demo`/`--demos`) opens one at `/r/<id>/` (overlay `/r/<id>/overlay`) and copies its link;
pressed again, it returns to your room on that match. The match's own page never changes.

- The opener owns it and is its first admin. Admins make others admin; the owner stays one.
- Admins pause (space), set speed (the speed button steps 1×, 2×, 4×) and seek (← → by 5 s);
  everyone sees the same.
- Admins move the room to another map of a live match ([Maps](#maps)).
- The marker (✒︎, `d` or `m`) draws on the map for everyone, the room's overlay too, until
  cleared (⌫ or `c`); in TF2 a fence along the floors, with an arrowhead at its end.
  Each admin picks a colour by the swatch after their name; `r` draws in red, `b` in blu, `y` in
  their own again (kept in the browser). A tool that is on shows in that colour.
- A jump arc (↷ or `a`): two clicks, where the jump starts and where it lands, draw a rocket or
  sticky jump between the floors under them, straight up then over and down, shaded dark to
  bright by its height; in TF2 too, there in the drawer's colour throughout. The tool stays on
  for the next arc, until Esc, its button or another tool. An arc stays, with the marker, until
  cleared.
- A circle (◯ or `t`): each click puts a small ring on the floor there, "stand here"; in TF2 a
  ring fence. It stays on for the next, and the circles stay with the marker until cleared.
- The spotlight (☀ or `f`): a click lights the floor there in your colour, "look here"; the next
  click moves it. In TF2 it is a light on the floor (one at a time is all a TF2 client shows;
  not seen with dynamic lights off). It stays with the marker until cleared.
- A note (T, or `n`): a short text (40 characters) where you click with T on, or where the
  pointer is with `n`. Over a player (their card in the HUD, their name in the events or chat,
  their dot) it goes on them and follows them (hidden while they are dead); else it goes on the
  floor there. Type it; Enter or clicking away places it, Esc lets it go. In TF2 it is the game's
  text bubble, shown again after every full update. Notes, 10 at most, stay with the marker until
  cleared.
- Voice from outside the match (a team's Discord, casters: see the viewer's Voice) plays in TF2
  too: the relay sends it as the player's own voice, or for someone who is no player in a slot
  nobody is in (TF2 shows them as unconnected; each their own, so two talk at once), and only on a
  full server as SourceTV's, one at a time. TF2 plays injected voice at a level of its own that
  wanders, and a voice of no player may fall silent there after a while (its talking mark still
  shows): the page plays every voice as sent, and is the one to listen to.
- People are listed by the name they give (kept in the browser) or Guest N, known by the
  `stvtf_guest` cookie (pages only see numbers), or by Steam id when [signed in](site.md#sign-in).

## View

An admin sets how everyone sees the map:

- **free**: everyone their own camera.
- **auto**: auto zoom for all.
- **admin**: everyone sees that admin's part of the map, fitted to their screen. Any admin
  dragging or scrolling moves it; the latest leads.
- An admin clicking a player has everyone follow them at that admin's zoom; stopping returns to
  the view before.

Viewers move the camera only when free; admins always. The room's overlay follows the view and
is not listed.

## Maps

A live match keeps every map it played, within its last 3 hours. A room is on one of them.

- **A map is a map load.** A load starts at a snapshot after a `server` line naming another map, or
  when the server's ticks start over (the same map again is another map). A reconnect, whose ticks
  go on, is not one. Maps are numbered from 0 by load; the number names the map's demos and marker.
- **Play.** A map has play (`ready`) after a second of ticks: the frozen frame a load starts with is
  not play. A map without play is not listed. A map after another begins at its first frame of
  play.
- **The end.** A map is over once the server says it is changing. A room on it plays to its last
  frame and waits there; nothing of the next map is applied. A map whose ticks go on for 5 s after
  all was not over, and its rooms play on.
- **Following.** When its map ends, a room follows if it is playing at 1x within 3 s of the end. A
  room opened in the gap follows. A following room moves to the newest map with play, at live.
- **Touches.** After the map ended, a seek, a pause, a speed, a drawing, a note, a clear, or a view
  chosen or moved by an admin ends the following. One's own camera in a free view does not. Touches
  before the map ended do not count.
- **Moving.** An admin moves the room to any map listed: the latest at live, another at its start.
  A map dropped or without play is refused: `Map gone`. A move ends a view that follows a player.
- **Live on a map that is over** follows again: to the newest map with play, or else the room
  waits at the end, playing at 1x, and moves when the next map plays.
- **Voice in the gap.** Voice from outside the match that arrives while a room waits at its map's
  end is played to its pages, and to its relay while it plays at 1x, until a later map has play.
- **The marker** is per map: gone on another map, back when the room returns.
- **The bar.** Each map's clock starts at 0:00. The status reads `Map over`, then
  `Next map ready`, paused too. Admins get `Next map` and, with more than one map, a maps menu
  (`▤`); a map played again reads `<name> 2`, `<name> 3`.
- **The match's own page** follows live. A viewer's own rewind stays on its map; Live takes it
  back.

## Recording

The match is kept in memory in 10-second chunks, each starting from a joinable state, so a seek
replays at most one. Rooms on a match share it. A live match records from first watched: a room
starts at live, can go back to the start, and waits at live rather than passing it (it counts as a
viewer). Only the last 3 hours of play are kept; a map with nothing left is dropped. A room
counts towards `--max-matches` and ends a minute after its last viewer.

## Across restarts

With `--sessions`, each room is saved once a second (sealed; a demos.tf demo's output beside it as
`demo-<number>.zst`), and the next process picks it up when its pages reconnect: position, pause,
speed, people, admins, view, its map and whether it follows, the marker of each map. Picked up
within 2 minutes of its last save, it is where it played on to since; a room at live is at live.
A live recording goes there as `live-<match>.gz`, a chunk at a time, its parts with it; the next
process goes on from it ([deploy](deploy.md#relays)), and it goes when the match ends. A saved
room nobody returns to within an hour is dropped (swept every 5 minutes).

## In TF2

With `--relay-ports 27100-27199 --relay-host HOST` (and `--sessions`), or `--relay-socket` to
relays in a process of their own ([relays](deploy.md#relays)), each room is a SourceTV address:
the sidebar shows "In TF2", `connect HOST:PORT; password "PW"` and a `steam://connect` link. A TF2
client there sees the room's moment as a spectator with a free camera: paused, seeking and at
speed with it.

- A room gets a port and random password when its page (not overlay) opens, kept until it ends,
  through deploys ([relays](deploy.md#relays)) and restarts (same port while free). Someone in TF2
  keeps the room open.
- A room that moves to another map signs the TF2 clients on to that map's demo (a map load), at
  once, paused or not. Into the demo the next process records of the same map load (a deploy)
  they play on, with a full update.
- A relay that cannot start (ports full, demo not there yet) is retried; one that stops is replaced.
- It plays the match's `.dem` (stvtf's docs/relay.md, "Playing a demo"): a demos.tf demo's as
  `demo-<number>.dem`, a live match's as `live-<match>-<load>-<tick>.dem`, one per server
  connection: the map's number and the tick of its first frame. Written only where rooms are
  relayed.
  - A demos.tf demo's are kept as [site](site.md#demostf-demos) says.
  - A live match's are kept while it runs. A map's go when the map is dropped, all when the match
    ends; those of a match no longer running, 3 hours after last written.
  - One with comms (voice from outside the match, written into it on download) is then kept as
    `kept-<match>-<load>-<tick>.dem` for 30 days, within 25 GB (`STVTF_COMMS_GB`: 10 in au
    and sea, whose disks are small).
    The speakers list, and the page of a match that is gone, list them: each to download
    (`GET /w/<match>/demos/<load>-<tick>.dem`) and to watch here (`GET /w/<match>/watch/<load>-<tick>`),
    played with its comms as a demo of its own (as a [demos.tf demo](site.md#demostf-demos) is,
    at `/w/comms/<id>/`, where a room can be opened on it). That page also says the day it was
    played, how long each map is and the day they go.
    Built, each speaker's speech is put back to back, which closes the small gaps in the
    recording. Pauses stay: after Discord's silence frame, or over 300 ms.
  - Whose a match's comms are is kept beside them, as `kept-<match>.json`: who started it
    (`owner`, a 64-bit Steam id), who played in it (`players`: account and name) and who talked
    in it (`speakers`: a player's account, or who a voice is where it talks and its name there).
    Written at the first word said, again as a player joins or someone else talks, and as a demo
    is kept; gone with the match's last demo. `/comms` lists such a match for who started it (with nobody known to have, for who talked
    in it), and for the site's streamers ([site](site.md#matches-with-comms)).
    A match kept before there was such a file gets one as the server starts, from its files: its
    speakers from its `.voice` files and picks, its players from its demos (read once, on a
    thread of its own). Who started it is not in those, so it has no owner.
  - Swept every 5 minutes.
- Demos of an older TF2 build (other class tables) cannot be played to a client; the sidebar
  says so, as it says any reason the relay cannot play.
- `--demo`/`--demos` rooms are relayed if the `.dem` is beside them under the same name
  (`demo.dem` for `demo.jsonl.gz`).

## Cameras

Cameras are placed on a map once and used in every room on it: where each is and the spot it
looks at. In a room, the Cameras layer (behind ⚙) shows them as markers on the map.

- An admin's click on a marker, or on a camera's name in the panel, puts the room's relay there
  for those watching in TF2 (on `spec_autodirector 1`); a click on it again, or following a player,
  gives the camera back: the
  clients go to a player's eyes, and on with the demo's own director from there. Another map
  ends it too. TF2 takes no field of view from it. Posted with a `path` (`POST /r/<id>/camera`:
  each moment of it the seconds in, where the camera is and what it looks at), the relay's camera
  sets off along it from there, and stays at its end; the game itself moves it between frames.
- A camera may have a move: placing it, **+ End** (or an orbit round what it looks at) gives it
  an end frame, reached straight or in an arc round what it looks at over the seconds set; or
  **Record** (R) counts down, then keeps a flight flown in the picture until R again, evened out
  (where the browser lets the picture hold the pointer, the mouse looks round as in the game, and a
  click ends it too). The bar under the picture plays it
  there, and **TF2** in the room's relay. Saved, it is kept with the camera; its way and its end
  show on the map, and ▶ by its name sets the relay's camera off on it. The pages work out its
  moments; the relay takes them as they are. A move goes by the match's own time: faster at 2×,
  not at all while the room is paused; the ▶ of the page that set it off counts by the clock.
- The site's streamers (anyone, where nobody signs in) place them: Add or Edit in the panel, drag
  the camera and its aim, the wheel over either (or the panel) for its height. The panel says how much of
  each capture area shows. A camera in something solid, out over the void, or with something between
  it and its aim is red.
- While one is placed, a picture in the corner shows what it would see: the map's floors and
  walls flat shaded, players as pills (three.js, `app/vendor/`, loaded then).
  It steers from there: a drag looks round, a click aims at what is under it, the wheel and
  WASD move it (Q down, E or Space up, Shift faster); the picture's corner resizes it. The arrows
  nudge the part last held on the map, Ctrl+Z takes a change back, Esc cancels.
- A room's other admins place cameras the same way, for that room alone: on its map, shown to
  everyone in it, kept as long as the room. A streamer who is an admin does too, with Room only
  on a new one.
- The map's cameras show to the site's streamers only; the room's own to everyone in it. Where the
  relay is otherwise is marked for streamers alone; another admin gives it back with Director.
- They are kept by map name in `cameras.json` in `--sessions`. A map with none has those of the
  same map under another version's name (`cp_gullywash_f9` on `cp_gullywash_final1`), the
  latest changed, listed as from there; the first change made keeps them under its own name.
- One stv.tf holds them for all regions, the one that holds who is who
  ([deploy](deploy.md#voice-from-discord)): the others pass each change on to it and ask it
  every half minute what changed, with the regions' key (`GET /cameras?since=<version>`).

| | |
|---|---|
| `GET /cameras/<map>` | `{"map", "cameras": [{"id", "name", "pos", "aim"}]}`: `map` is the name they are kept under |
| `POST /cameras/<map>` | a streamer: `{"name", "pos", "aim"}` places one, with `id` it is changed, `{"id", "remove": true}` takes it away; up to 32 on a map; 400 with why |
| `GET /sight/<map>` | what blocks sight there, for the page to tell what a camera shows: a line of JSON (`origin`, `vox`, `dims`), then a bit per voxel that something solid fills, `(x * ny + y) * nz + z`; built when first asked for, on a map being watched |

## Routes

| route | |
|---|---|
| `GET /w/<id>/room` | 200 when a room can open, 409 when not (demo still fetching), 410 when it never will |
| `POST /w/<id>/room` | opens one: `{"page": "/r/<id>/"}` |
| `GET /r/<id>/me` | `{"id", "admin", "signed", "streamer", "cameras", "signin"}`: caller's number, admin, signed in, streamer, places cameras, sign-in offered |
| `POST /r/<id>/claim` | a signed-in streamer makes themselves admin |
| `POST /r/<id>/name` | `{"name"}` |
| `POST /r/<id>/ink` | admin: `{"ink": "#rrggbb"}` |
| `POST /r/<id>/admin` | admin: `{"person": <number>, "admin": true\|false}` |
| `POST /r/<id>/view` | admin: `{"mode": "free"\|"auto"}`, `{"mode": "follow", "player": <id>, "w", "h"}` (area round them) or `{"mode": "admin", "cx", "cy", "w", "h", "rot"}` (area they see), with `"page"` (the tab's name). `"take": true` chooses the view; without it, a camera move, counted only while the view is of its kind. That page leads from then on |
| `POST /r/<id>/map` | admin: `{"load": <n>}` moves the room: the latest map at live, another at its start; the room's own, over, follows again; 400 `Map gone` for one dropped or without play |
| `GET /r/<id>/marks` | the marks of the room's map |
| `POST /r/<id>/control` | admin: `{"paused", "speed", "seek"}` (any; `seek` in ms) |
| `POST /r/<id>/arc` | admin: `{"from": [x, y], "to": [x, y]}`, a jump arc between the floors under them, `from` the launch; 400 with why when there is no floor there, they are too close or the map is not built |
| `POST /r/<id>/circle` | admin: `{"at": [x, y]}`, a circle on the floor under it; 400 with why when there is no floor there or the map is not built |
| `POST /r/<id>/light` | admin: `{"at": [x, y]}`, the spotlight on the floor under it, from where it was; 400 with why when there is no floor there or the map is not built |
| `POST /r/<id>/note` | admin: `{"text", "at": [x, y]}` (on the floor there) or `{"text", "player": <id>}` (following them); 400 with why when it is empty or too long, there is no floor there, the map is not built or the room has its 10 notes |
| `POST /r/<id>/leagues` | admin: `{"players": [{"steamid", "team"}]}` (up to 40): `leagues`, each a `league`, its `players`' names by SteamID and the `teams` (by side) most of a side is on, the one knowing most first; asked of the sites (`<site>/league_players`) one question at a time, kept an hour; only players of the room's match are asked about, a room 6 times a minute at most |
| `POST /r/<id>/names` | admin: `{"players": {<SteamID>: name}, "teams": {"red", "blue"}}`, in place of the names before; an empty name is the game's own; 400 with why for a name over 32 characters |
| `POST /r/<id>/score` | admin: `{"team": "red" or "blue", "score": 0 to 99}`: the score that team shows now, kept as what to add to the game's for this game (the map, up to its score's next reset); those watching in TF2 see it too |
| `POST /r/<id>/camera` | admin: `{"pos": [x, y, z], "aim": [x, y, z]}` puts the relay's camera there, `{}` gives it back ([cameras](#cameras)) |
| `POST /r/<id>/cameras` | admin: a change to the room's own cameras on its map, as `POST /cameras/<map>` takes |
| `POST /r/<id>/clear` | admin: clears the marker of the room's map |
| `POST /r/<id>/draw` | admin: `{"stroke": <id>, "points": [[x, y, ms], …]}`, up to 256, ms into the stroke; later points continue it; pages draw at that pace, 40 ms behind |

## Stream lines

The room's event stream adds:

| line | |
|---|---|
| `relay` | `connect`, `port`, `password` while it has one, `address` (its IPv4, for the `steam://connect` link); `problem`: why it cannot play |
| `marker` | the room's map's permanent marker: `strokes` (`stroke`, `by`, `points`, `ink`; a jump arc's `arc`, its points `[x, y, z]` from launch to landing; a circle's `circle`, its centre `[x, y, z]`; the spotlight's `light`, its spot `[x, y, z]`; a note's `note`, its `text` and `player`, its spot the point), `max` (8000 points); on join, empty too |
| `arc` | a jump arc drawn: `stroke`, `by`, `ink`, `points` (`[x, y, z]`, launch to landing) |
| `circle` | a circle put down: `stroke`, `by`, `ink`, `at` (`[x, y, z]`, its centre on the floor) |
| `light` | the spotlight put down, in place of where it was: `stroke`, `by`, `ink`, `at` (`[x, y, z]`, on the floor) |
| `note` | a note put down: `stroke`, `by`, `ink`, `text`, and `at` (`[x, y, z]`, on the floor) or `player` |
| `clear` | `by` |
| `view` | as posted, with `by` |
| `names` | the room's names: `players` by SteamID, `teams` by side; on join too |
| `score` | what the room adds to the game's score where it is now: `blue`, `red`; on join too |
| `camera` | where the relay's camera was put: `pos`, `aim`; neither when it is the director's; on join too |
| `cameras` | the room's own cameras: `on`, by map, each `[{"id", "name", "pos", "aim"}]`; on join too |
| `people` | `id`, `name`, `admin`, `owner`, `signed`, and `ink`, `steamid` when set |
| `draw` | as posted, with `by` |
| `playback` | of the room's map: `paused`, `speed`, `at`, `length` (ms), `start` (first moment kept), `origin` (map start), `rounds`; `live` (the newest map, not over); `load` (its map's number); `over`; `maps` (`load`, `map`, `ready` of each map with play, and the room's own); `marks` (how many the match has); on change and every second while playing |
| `seek` | before the state at the new position |
