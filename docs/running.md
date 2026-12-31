# Running

```
stvtf-web [--public] [--behind-proxy] [--max-matches 20] [--linger 3] [--base-path /live] [--home URL]
          [--sessions DIR]
          [--demo MATCH.jsonl[.gz]] [--demos DIR] [--listen 127.0.0.1:8080] [--hz 20]
          [--cache DIR] [--backpack DIR] [--no-warm] [--offline] [--logs DIR]
          [--relay-ports 27100-27199 --relay-host HOST]          (rooms in TF2, see rooms.md)
          [--relay-socket SOCKET]                  (their relays in another process, see deploy.md)
stvtf-web --relay-daemon SOCKET --relay-ports 27100-27199 --relay-host HOST   (that process)
stvtf-web --relay-clients SOCKET                           (how many TF2 clients that process has)
stvtf-web HOST:TVPORT [--password tv] [--listen …] [--hz 20] [--cache DIR] [--backpack DIR]
stvtf-web --replay FILE.jsonl [--listen …]
```

`--name value` or `--name=value`. Unknown or repeated options are errors.

Settings for a deploy (keys, voice, Discord, region) are options too, each with an environment
variable: `stvtf-web --help` lists them all, like `--token-key` (`STVTF_TOKEN_KEY`). Keys are best
set in the environment, where other users of the machine cannot see them; `--help` never shows
their values. A variable set to nothing is unset, and a switch is on when set to `1`.

## Matches

Without a server, open `/` and paste a SourceTV connect string (or paste it in the terminal).
Each match gets `/w/<id>/`, its overlay `/w/<id>/overlay`. The same server again joins the match
already watched.

Connect strings: `connect HOST:PORT; password "tv"`, `HOST:PORT tv`, `HOST; password tv` or `HOST`.
No port means 27020; a game port means game port + 5.

Given `HOST:TVPORT`, it watches only that match, at `/`. `--replay` plays a saved
`stvtf connect` output at recorded speed, for working on the page.

- A match nobody watched for 3 minutes is disconnected, unless it is being played (2+ players on
  teams, data in the last minute): then it stays, recorded, for up to 6 hours. `--linger MINUTES`
  changes the 3 minutes.
- A server watched again after its match was disconnected gets a new link. To keep a server's
  link, and an overlay's address in OBS, for a whole event, pass a long `--linger`, like
  `--linger 1440` for a day. `--sessions` keeps the links across restarts.
- `--max-matches` caps matches at once; when full, the one unwatched longest (3 minutes at least)
  makes room.
- `--public` is for a server on the internet: it refuses private and internal addresses, and does
  not start without `STVTF_TOKEN_KEY` ([a site](site.md) signs people in) or an
  [organiser key](#organiser-key), as anyone could start matches, upload and list the recordings.

## Limits per person

By Steam id (start link or signed in), else by address (IPv6 by /64): at most 4 matches, 2 rooms
and 3 private playbacks. One more ends their oldest unwatched for 3 minutes (any private playback),
or is refused. Streamers, admins and this machine have no limit.

How often an address may open matches, rooms and playbacks or download a demo with its comms
(20 a minute, 10 at once), upload (60 a minute, 30 at once), post to a room (20 a second, 100 at
once) and ask the leagues for a room's names (4 a minute) is limited too, each times
`--people-per-address` (16; `0` turns the limits off). Over it, the answer is `429 Slow down`.
This machine has no limit.

Asking the voice bot into a Mumble channel makes it connect to the server named, so that is
limited as well: 6 a minute for an address (however many people it is; none with
`--people-per-address 0`), and for one match 8 at once, then 4 a minute.

The address is whoever connected. Behind a proxy that is the proxy, so pass `--behind-proxy`
(or set `STVTF_BEHIND_PROXY=1`): the address is then the last in `X-Forwarded-For`, which the
proxy wrote, or the one before it when that last one is Cloudflare's. Nothing a client wrote
before those is read. Only do so when nobody can reach the server except through the proxy.
Behind a proxy no address counts as this machine.

## Organiser key

Without a site in front, anyone who can open the page can start matches, place cameras, upload
demos and get a match's voice invite. Set `STVTF_ADMIN_KEY` to keep those for whoever has the
key: they enter it on the front page. Everyone else can still watch and open rooms. The key holder
has no limits per person and can make themselves admin of any room. After a restart the key is
asked for again. It cannot be combined with `STVTF_TOKEN_KEY`.

## Sessions

`--sessions DIR` keeps a file per match (sealed with a key derived from `STVTF_TOKEN_KEY` when
set, see [tokens](site.md#tokens)) and picks them up
on start, same links, same feed: a restart is a pause of a second or two. Rooms are saved there
too, see [rooms](rooms.md#across-restarts).

SIGTERM or Ctrl-C disconnects every match cleanly (otherwise the server holds the slot for 300 s);
a second Ctrl-C exits at once. `--replay` has nothing to disconnect and takes the second.

`--logs DIR` keeps what the server says of itself in `DIR/web.<date>.log` too (a relay
process's in `relay.<date>.log`), see [deploy](deploy.md#logs).

`SENTRY_DSN` has what goes wrong told to Sentry, see [deploy](deploy.md#faults).

## Maps

On start it fetches the demos.tf overviews and builds geometry for the maps in `maps.txt` (the
most played on serveme.tf). Other maps are built when first viewed, and only then, so nobody can
fill the cache with all of fastdl. Maps build in parallel, each once; only the geometry is cached.
`--no-warm` leaves it all to first viewers. See [development](development.md#map-backgrounds).

The rendered overviews are not fetched. Unpack maps.tf2.lol's two bundles into the cache:

```
mkdir -p cache/rendered
tar -xjf rendered-large.tar.bz2 -C cache/rendered   # large/<map>.webp
tar -xjf world-info.tar.bz2 -C cache/rendered       # json/<map>.json
```

Without them, maps show demos.tf's overviews.

`--offline` fetches nothing: maps and overviews come only from the cache. A map that is not built
yet is built from `<map>.bsp` in the cache, if you put it there; that file is kept. A map file
fetched from fastdl is not.

`--backpack DIR` holds the item pictures, served at `/backpack/<name>` (default `backpack`,
`/usr/share/stvtf/backpack` in the image).

## Fixed demos

`--demo MATCH.jsonl[.gz]` adds `/w/demo/`: a saved `stvtf` output on a loop. No token, never
disconnected, outside `--max-matches`, holds still while unwatched. `--demos DIR` does the same
for every `NAME.jsonl[.gz]` there, at `/w/NAME/` (letters, digits, `_`, `-`).
