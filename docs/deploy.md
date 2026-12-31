# Deploying stv.tf

`config/deploy.yml` is the Kamal config: one app per region on the serveme.tf web hosts.
`STVTF_TOKEN_KEY` comes from `~/.config/stvtf/token.key` (shared with serveme.tf): `bin/build` and
`bin/deploy` stop when that file is missing, empty or not 64 hex digits, and the server does not start without it.

| command                          |                                                                                                         |
| -------------------------------- | ------------------------------------------------------------------------------------------------------- |
| `bin/build`                      | builds and pushes the one image all regions run                                                         |
| `bin/deploy [REGION...]`         | deploys it, in parallel (default: all four)                                                             |
| `bin/relays [--now] [REGION...]` | restarts the relays at the version `bin/build` pushed (boots them the first time); for a change to them |

The registry is ghcr.io, with two classic tokens in `~/.config/stvtf/`: `ghcr.token` (scope
`write:packages` only), which `bin/build` pushes with, and `ghcr-pull.token` (scope
`read:packages` only), which the hosts pull with. Kamal leaves its login on every host, so
they get the one that cannot push. Without `ghcr-pull.token` they get `ghcr.token`.

Every Kamal command needs a region: `-d eu`, `-d na`, `-d au` or `-d sea`.

## Versions

An image is tagged with both commits it was built from: `<stvtf-web commit>_stvtf_<stvtf commit>`,
12 characters each. `bin/deploy` and `bin/relays` work out the same tag from the two checkouts,
so right after `bin/build` they find the image by themselves.

Set `VERSION` to deploy any other image:

```
VERSION=8a63a345b456_stvtf_dc2423f019d6 bin/deploy eu
```

You need it when:

- either checkout has uncommitted changes. `bin/build` then adds `_uncommitted_` and a random
  part to the tag, and the other two scripts refuse to guess it. The tag is in `bin/build`'s
  output, on the line that names `ghcr.io/arie/stvtf:`.
- a commit may land in either checkout between the build and the deploy. Note the tag after the
  build and pass it to both scripts.
- you roll back.

What runs now: `kamal app version -d eu` for the site, `kamal accessory details relay -d eu` for
the relays (the tag is in the image name).

## Rolling back

Deploy the older tag again. The image is still in the registry.

```
VERSION=<older tag> bin/deploy [REGION...]
VERSION=<older tag> bin/relays [REGION...]   # only if the relays changed too
```

`bin/relays` leaves a region whose relays already run that code. Relays older than the hand-over
(see [Relays](#relays)) drop their TF2 clients when they stop.

## A new region

On the machine you deploy from:

- this repository and [stvtf](https://github.com/Arie/stvtf) side by side (`../stvtf`): the
  image is built from both;
- Docker, and Kamal (`gem install kamal`, needs Ruby);
- the key `~/.ssh/id_kamal`;
- in `~/.config/stvtf/`: `ghcr.token`, `ghcr-pull.token` and `token.key`, and if used `peer.key`,
  `bot-<region>.key`, `discord-client.id`, `discord-client.secret` and `sentry.dsn`
  (`.kamal/secrets-common` says what each is);
- `.kamal/secrets.<region>` (copy another region's): it names the region's `bot-<region>.key`.
  The voice bot needs the same key for the new host (its `STVTF_HOSTS` and `.kamal/secrets`).

On the host:

- Docker, and a user `kamal` who may run it and accepts that key;
- serveme.tf's kamal-proxy, which stv.tf shares;
- the relays' UDP ports open in the firewall: 28100-28119 (28100-28103 in au).

In `config/deploy.<region>.yml` (copy another region's): `--relay-host` is a name that reaches
the host directly. A name that goes through Cloudflare does not work, because Cloudflare passes
no UDP.

Then, in this order:

```
bin/build
bin/deploy REGION    # first: it makes the /data volume, owned by the app's user
bin/relays REGION    # boots the relays
```

After that copy in `demo.jsonl.gz` (`config/deploy.yml`, volumes) and the rendered overviews
([Docker](#docker)). Not before the first deploy: a volume made by another container belongs to
root, and the app cannot write to it.

## Voice from Discord

Every region takes voice from the voice bot (its own repository, `stvtf-voice-bot`, with a Kamal
config of its own) with a key of its own, `STVTF_BOT_KEY`, from `~/.config/stvtf/bot-<region>.key`
(`openssl rand -hex 32`); without a key a region takes none ([keys](#keys)). Europe is where people link
Steam (`/voice/link`), for all regions: its Discord application's client id and secret come from
`~/.config/stvtf/discord-client.id` and `discord-client.secret`, and the application's OAuth2
redirect is `https://stv.tf/voice/linked`. The links are kept in `/data/sessions/voice-links.json`.
`STVTF_VOICE_BOT` (in `config/deploy.yml`) is where the bot is added to a Discord server, shown
with the invite.

A Mumble server must be out on the internet: one on the machine itself or its network is
refused, by stv.tf and by the bot. At a LAN, where the Mumble server is on the network there,
set `STVTF_MUMBLE_ANYWHERE=1` for both.

Who is who in a channel (a Discord user or a Mumble certificate, and the SteamID someone put
them on) is kept on Europe too, in `/data/sessions/voice-who.json`: the other regions name it
with `STVTF_VOICE_HOME` (in their `config/deploy.<region>.yml`), tell it what is said on their
pages and ask it every half minute what changed, with the regions' key (`STVTF_PEER_KEY`, from
`~/.config/stvtf/peer.key`).

Someone who has the bot forget them (`/stv unlink`) is erased on Europe (`POST /voice/forget`,
answered `409` by a region that is not the list's home): the link is dropped, and in the list
their id stays alone, with no name and no SteamID, marked `"by": "erased"`. The mark is what
makes it hold: the other regions take it over as any change, over what they have of them; what a
region said before it had the mark is not taken (regions say which version of the list they
had); and a link of theirs at a serveme.tf site is not taken in again. Said to be someone on a
page afterwards, they are known again. A region on an older version keeps them as nobody, with
their id, so deploy the regions before Europe, and the bot last.

The cameras casters place on maps ([rooms](rooms.md#cameras)) are kept there the same way, in
`/data/sessions/cameras.json`.

A Discord user in a channel whom nothing is known of is looked up at the serveme.tf sites
(`STVTF_LINK_SITES` in `config/deploy.yml`; all four, by every region): each is asked in turn
who that one user is (`<site>/discord_links/<id>`, with a token for that user sealed with
`STVTF_TOKEN_KEY`), and what the first that knows them says reaches the other regions through
Europe. They are asked again after a day, or after ten minutes when no site knew them. A caster's
word on who is who stands over a link; a match starter's does in their own match, and is a
suggestion elsewhere.

Voice held for a match's delay goes over a deploy: the old container saves what it holds
(`/data/sessions/held-<match>-<process>`) every 5 s while it changes and as it stops, and the new
one plays it at its tick. After a crash what came in since the last save is gone, as is what was
due in the 7 s after it; the rest plays, late by no more than 30 s. A version that does not know
these files leaves them be.

### Keys

Two keys, so that one taken from a region's host opens little:

| variable | file in `~/.config/stvtf/` | who has it | what it opens |
| --- | --- | --- | --- |
| `STVTF_BOT_KEY` | `bot-eu.key`, `bot-na.key`, `bot-au.key`, `bot-sea.key` (`.kamal/secrets.<region>`) | that region, and the voice bot (its `STVTF_BOT_KEYS`) | on that region only: posting voice and a channel's status, the Mumble channels wanted (`GET /voice/mumble`), who a Discord user is (`GET /voice/who`, asked of Europe) |
| `STVTF_PEER_KEY` | `peer.key` | every region, not the bot | on Europe: who is who (`/voice/known`) and the cameras (`GET /cameras`, `POST /cameras/<map>`) |
| `STVTF_VOICE_KEY` | `voice.key` | every region and the bot | both of the above, everywhere: the one key of before, to be retired |

A region accepts each key that is set, for its own routes only: the bot's key gets `401` on the
regions' routes and the other way round. `STVTF_VOICE_KEY` is accepted on both while it is set.
A region asks Europe with `STVTF_PEER_KEY`, or without one with `STVTF_VOICE_KEY`. Routes whose
keys are all unset answer `404`.

Going from the one key to these, with nothing interrupted. Each step leaves every pair talking:
the old key is accepted until the last step.

1. Make the keys, once, on the machine you deploy from:

   ```
   cd ~/.config/stvtf
   for r in eu na au sea; do (umask 077; openssl rand -hex 32 > bot-$r.key); done
   (umask 077; openssl rand -hex 32 > peer.key)
   ```

   `voice.key` stays for now.
2. `bin/build`, then `bin/deploy eu`, alone and first: Europe is the one the others ask, and must
   know `peer.key` before one of them asks with it. It still takes `voice.key` from the regions
   and the bot.
3. `bin/deploy na au sea`. Each now asks Europe with `peer.key`, and takes the bot's voice with
   its own key or `voice.key`. (A region deployed before Europe is refused there, `401` in its
   log every half minute, until Europe is deployed; what was said on its pages meanwhile is told
   then.)
4. The voice bot: `bin/build && bin/deploy` in `stvtf-voice-bot`. It now sends each region its
   own key.
5. Check that the new keys work: the bot's log has no `key refused`, and the logs of na, au and
   sea no `not kept up` (`kamal app logs -d na | grep 'not kept up'`).
6. Retire the old key: `mv ~/.config/stvtf/voice.key ~/.config/stvtf/voice.key.retired`, then
   `bin/deploy` here (all regions, any order) and `bin/deploy` in `stvtf-voice-bot`. From then on
   `STVTF_VOICE_KEY` is empty everywhere and neither key does the other's work. Delete the file
   once no rollback to an image from before step 2 is wanted: such an image knows only
   `STVTF_VOICE_KEY`.

To change one region's bot key later: write the new `bot-<region>.key`, deploy the bot and that
region one right after the other (voice to that region is refused in between; the bot posts it
again for as long as the match's delay).

## Logs

What the app and the relays say of themselves is on the containers' own logs
(`kamal app logs -d REGION`, or `kamal logs -d REGION` to follow them, and
`kamal accessory logs relay -d REGION`), which go with the container at the next deploy, and with
`--logs` (every region has it) in files too: `/data/logs/web.<date>.log` and
`/relay/logs/relay.<date>.log`, a new one each day (UTC) and a week of them kept, each line with its time.
A day's file stops at 256 MiB (its last line says so; stderr and the collector still get the
rest), so the files of either take at most 1.8 GB.
`RUST_LOG` says how much is said (default `info`; `RUST_LOG=info,tower_http=debug` adds a line
for each request).
They say when a match, a room or a relay starts and ends, who joined a room (by Steam id when
signed in), and of each relay (by its port) the TF2 clients that came and went (by name, their
address without its end), why they left, and every jump and pause.

```
kamal app exec -d na --reuse 'tail -200 /relay/logs/relay.$(date -u +%F).log'
```

## Faults

What goes wrong is told to Sentry too (the `stvtf-web` project of the serveme organisation), by
the app and the relays alike, when `SENTRY_DSN` is set (`~/.config/stvtf/sentry.dsn`; without it
nothing is sent):

- a panic of any thread, with its stack;
- the lines of the log that should never be said (a save that failed, a recording or clients
  not handed over, no port for a relay), each kind once a minute at most;
- what a viewer's page reports of itself (`POST /fault`: an error or a rejected promise, five a
  page, 10 a minute from an address and 30 a minute of all at most), with the room's or match's
  path and the Steam id of a viewer who is signed in.

Each says its region (`STVTF_REGION`), whether the app, a relay or a page said it, and its
version (`SENTRY_RELEASE`, the image's). A page's report has its viewer's address; nothing else
has an address, and no names are sent.

## Relays

The rooms' TF2 relays run apart from the app, as the Kamal accessory `relay`
(`stvtf-web --relay-daemon /relay/relay.sock …`, same image). A deploy leaves them be: TF2 clients
stay connected and the new app picks the relays up over `/relay/relay.sock` (`--relay-socket`).
The app runs as `stvtf` (52100), the relays as `stvtf-relay` (52101): ids no host account has.
The relays run without capabilities, on a read-only filesystem, in the host's
`serveme-stvtf.slice` (whose egress serveme.tf's firewall limits). They read the demos in the
app's `stvtf-cache` volume, mounted read-only, and write only to their own `stvtf-relay` volume
at `/relay`, which the app mounts read-only for the socket.
TF2 clients are told to download maps from `https://fastdl.serveme.tf`, whatever the server or
demo watched says.
A room watched only in TF2 survives a deploy too.

Restarting the relays (`bin/relays`) keeps their TF2 clients: told to stop, the relay process
writes each room's clients to `/relay/relay.handover` (their connections, and all they were sent
since they signed on; readable by the relays' user only, as it holds room passwords and clients'
addresses), and the next takes them in on the same ports within 25 s. They see a pause
of some seconds and a full update, no reconnect; a room that moved to another demo meanwhile
signs its clients on again, connected still. A client in its signon or a transfer at that moment
is told to `retry` (same port and password), as all are when the next process does not come in
time. The next process removes the file when it starts, whether or not it takes the clients
in.

`bin/relays` leaves a region whose relays run that code already, and one whose relays are of a
version before handovers (their clients would drop): `--now` restarts those too.

When the new relays cannot start (no image on the host, or they stop before they are ready),
`bin/relays` leaves the running ones and fails. After a change to the relay's settings in
`config/` it restarts them with `kamal accessory reboot`, which stops the old ones first and takes
some seconds longer. It cannot see a changed secret: run
`kamal accessory reboot relay -d REGION` yourself then.

A change to how rooms move between maps needs both, and the relays go first (`bin/relays`, then
`bin/deploy`): a new relay works with the old app, but a new app with an old relay shows TF2 the
level change at a map change, which can crash the client.

TF2 clients in a room of a live match play on through a deploy of stv.tf too: the next process
records the match in a demo of its own, and the relay goes on into that one with a full update,
no signon (it is the same map load of the same server). A room picked up plays on where its relay
is until it knows its own place.

A match's recording (`/data/sessions/live-<match>.gz`: zstd frames, despite its name from when
they were gzip members, which are still read) has one writer. The new container reads
it, and on as it grows (the old one closes its open chunk into it every second for a minute once
the folder is the new one's, which rooms on the new one play meanwhile), and connects to the
SourceTV itself; once its stream has a tick it asks for the file at that tick
(`live-<match>.take`). A new connection's first frame can be ahead of the stream (11 s seen), so
the old one, which looks every 250 ms, writes on until its own stream is 3 s past that tick, for
20 s at most, saying so at every look (`live-<match>.beat`) and closing a chunk every second. Then
it closes the last, writes no more and says so (`live-<match>.given`), and the new one goes on
from the tick after the file's last: nothing missing, nothing twice, none of its own signon. Told
to stop before it is asked (the new one still in its signon), the old one waits to be, 12 s at
most; told meanwhile, it records on until it has given, 15 s at most: its demo gets to that tick
too.

The old one gives its files as it stops too, and writes one again, whole, when the container
that took it is stopped first (a deploy that failed) or is gone without a word: the writer
touches `live-<match>.beat` every second, and 10 s without is gone. A file whose writer says
nothing for 3 s after the asking (a crash; a version before this gives at once, at whatever
tick) is taken as it is, as is any file 23 s after: what the old one had not written and the
time nobody was connected, or its stream was short of the tick asked at, are a hole. A stretch
an older version wrote twice is read once.

A room at live stays there: more than 3 s behind its recording's end (the file's tail come at
once) it goes to the end, as it does when the file is taken, and it is picked up at live.

A match running at a deploy goes on: the recording and its demos are picked up, and demos named
without a load (`live-<match>-<tick>.dem`) are given loads by their order in time, a lower first
tick than the file before starting the next. A version without maps does not read live
recordings and markers saved with them: a rollback to one starts them afresh, without markers.

The app never waits on a relay: it tells it where its room is only on a change (seek, pause,
speed, camera) or a drift of 250 ms, and leaves one that does not answer alone for 2 s. A relay
nobody asks about stops after 2 minutes.

## Docker

`Dockerfile` builds the server with the directory holding both repositories as context:
`docker build -f stvtf-web/Dockerfile .` (`Dockerfile.dockerignore` keeps it to the two crates).
Listens on 8080, caches maps in `/data`, answers `/up` for health checks. It runs `--public`, so
it needs `STVTF_TOKEN_KEY` (or `STVTF_ADMIN_KEY`) to start.

The rendered overviews go into each region's cache volume by hand, once and again when the
bundles change (see [running](running.md#maps)): copy the two bundles to the host, then

```
docker run --rm -v stvtf-cache:/data -v "$PWD":/in alpine sh -c \
  'mkdir -p /data/cache/rendered && cd /data/cache/rendered && tar -xjf /in/rendered-large.tar.bz2 && tar -xjf /in/world-info.tar.bz2 && rm -f large/*.jpg'
```

No restart needed; browsers keep the list of overviews for a day.
