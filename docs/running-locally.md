# Running locally

stv.tf on your own machine or LAN, with no serveme.tf account or tokens: paste a SourceTV
connect string, or play your own demos, and watch together in the browser and in TF2.

Tested on a clean Debian 13 (trixie); other Linux distributions work the same with their own
package names.

## Install

```sh
sudo apt-get install -y curl git build-essential
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
. "$HOME/.cargo/env"

git clone https://github.com/Arie/stvtf.git
git clone https://github.com/Arie/stvtf-web.git
cd stvtf-web
cargo build --release
(cd ../stvtf && cargo build --release)   # only needed to turn .dem files into demos
```

The two repositories must sit side by side: stvtf-web builds stvtf from `../stvtf`.

## Run

With `192.168.1.10` replaced by this machine's LAN address:

```sh
./target/release/stvtf-web --listen 0.0.0.0:8080 \
  --sessions sessions --demos demos \
  --relay-ports 27100-27109 --relay-host 192.168.1.10
```

Open `http://192.168.1.10:8080/` and paste a SourceTV connect string, such as
`connect 192.168.1.20:27020; password "tv"`. Each match gets
its own link, `/w/<id>/`, to send to others.

- **Watch together** on a match page opens a room, with you as its admin: pause, jump around the
  timeline, draw on the map (`d`), and click a player
  to have everyone follow them.
- **In TF2**: a room shows a `connect …` line and an *Open in TF2* link. TF2 clients there see
  what the room shows, paused and jumping with it; with `spec_autodirector 1` their camera
  follows the player the admin clicks.

Stop it with Ctrl-C, once: it disconnects from SourceTV cleanly. With `--sessions`, matches and
rooms pick up where they were when it starts again.

## Demos

Turn a `.dem` into a demo the viewer plays, in the `demos` folder:

```sh
../stvtf/target/release/stvtf demo demos/final.dem | gzip > demos/final.jsonl.gz
```

After a restart it is at `/w/final/`. Keep `final.dem` beside it: rooms play that file to TF2.
TF2 only plays demos recorded on its current version; a room says so when it cannot.

## Network

- Open TCP 8080 (the page) and UDP 27100–27109 (the rooms in TF2) in the firewall. Each room
  takes one UDP port while it is open, so the range is how many rooms TF2 can be in at once.
- Leave out `--public`: it refuses private and internal addresses, LAN servers among them, and
  does not start without a key.
- `--relay-host` should be an IP address: the *Open in TF2* link needs one.
- Map backgrounds come from the internet (demos.tf's overviews, map files from serveme.tf's
  public fastdl, cached in `cache/`). Without internet, see [At a LAN](#at-a-lan).

## At a LAN

An event without internet needs a few things set up beforehand.

### Game servers

In each game server's config:

```
tv_enable 1
tv_transmitall 1
tv_relayvoice 1
tv_maxclients 8
```

- `tv_enable 1` starts SourceTV at the next map change.
- `tv_transmitall 1` sends all players all the time. Without it the page only shows what
  SourceTV's own camera is looking at.
- `tv_relayvoice 1` sends the players' voice along. League configs often set it to 0; keep it at
  0 if the players should not be heard.
- The site takes one SourceTV slot on each server it watches, so count one more in
  `tv_maxclients` than you need for spectators and casters.
- The password in the connect string is the server's `tv_password`.

### Maps

Do this at home, while you have internet:

1. Start the site once and leave it running for a few minutes. It fetches demos.tf's overviews
   and builds the most played maps into `cache/`.
2. Get the nicer overviews: download `rendered-large.tar.bz2` and `world-info.tar.bz2` from
   [maps.tf2.lol](https://maps.tf2.lol/rendered/) and unpack them into the cache:

   ```sh
   mkdir -p cache/rendered
   tar -xjf rendered-large.tar.bz2 -C cache/rendered
   tar -xjf world-info.tar.bz2 -C cache/rendered
   ```

At the event, start the site with `--offline`, so it does not wait for an internet that is not
there. For every map the event plays that was not built at home (a newer version, a custom map),
copy its `.bsp` from the game server's `tf/maps/` folder into `cache/`. The site builds the map
from it the first time a match on that map is watched, and leaves the file there.

### Links for OBS

A match that nobody watches for 3 minutes ends, and the same server gets a new link when it is
watched again. Start the site with `--linger 1440` to keep matches, and so their links and
overlay addresses, for a day. With `--sessions` they also survive a restart.

### Who may start matches

By default anyone at the LAN who opens the page can start matches, place cameras and upload
demos. To keep that to yourself, start the site with a key:

```sh
STVTF_ADMIN_KEY='a long secret' ./target/release/stvtf-web --listen 0.0.0.0:8080 …
```

Enter the key on the front page. Everyone else can still watch and open rooms.

### Team voice

Teams' voice from a Mumble server at the LAN can be put on their match. Discord needs internet.

- Start the site with a key for the voice bot, and let it take a Mumble server on the LAN:

  ```sh
  STVTF_VOICE_KEY='another long secret' STVTF_MUMBLE_ANYWHERE=1 ./target/release/stvtf-web …
  ```

- Run the [voice bot](https://github.com/Arie/stvtf-voice-bot) with the same two settings; its
  README says how, under "At a LAN".
- Browsers only play voice on a page served over https. Put an https proxy in front of the site,
  on the same machine. With [Caddy](https://caddyserver.com/):

  ```sh
  sudo caddy reverse-proxy --from 192.168.1.10 --to 127.0.0.1:8080 --internal-certs
  ```

  Start the site with `--listen 127.0.0.1:8080 --behind-proxy`, and send people to
  `https://192.168.1.10/`. Their browser warns about the certificate the first time; they can
  go on past it. The bot, on that machine too, then reaches the site at `http://127.0.0.1:8080`.
- TF2 clients in a room hear the voice without the proxy.

### Limits

- A room takes 24 TF2 clients. For a bigger audience in TF2, open more rooms, or send people to
  the game server's own SourceTV.
- Each room that TF2 clients are in uses one port of `--relay-ports`.
- 512 pages can be open at once, 32 from one address.
- One person (at a LAN: one address) can have 4 matches and 2 rooms going. Whoever entered the
  organiser's key, and the machine the site runs on (not with `--behind-proxy`), have no such
  limit.
- The site watches 20 matches at once; `--max-matches` changes that.
- How often one address may open matches, rooms and playbacks, upload, and change a room is
  limited, enough for 16 people behind it. A NAT or proxy in front makes everyone one address:
  raise it with `--people-per-address 100` (or `STVTF_PEOPLE_PER_ADDRESS=100`), or turn the limits
  off with `0`. Past the limit the page is answered *Slow down*.
- A page can run up to 60 seconds behind, to line up with a stream: put the seconds at the end
  of its address, like `/w/<id>/overlay/45`.

`--help` lists every option; [running](running.md) has the details.
