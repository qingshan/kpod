# kpod server

An optional server for [kpod](../../README.md). It checks your shows for new
episodes, prepares transcripts, and keeps the queue your Kindle plays from.

It has two parts, which can share one machine:

- The **publisher** serves the queue, feeds, and transcripts, and stores
  everything in one SQLite database.
- The **runner** asks the publisher for work. It downloads submitted videos and
  episodes, and transcribes audio with
  [whisper.cpp](https://github.com/ggerganov/whisper.cpp). Nothing needs to
  connect to it.

## Before you start

You need:

- A Linux machine with systemd. It transcribes one episode at a time on the
  CPU, so a small server can take a long time per episode.
- A domain name pointing to it, with ports 80 and 443 reachable. The server must
  also be able to reach itself at that address.
- [Node.js](https://nodejs.org/) 24 or later, `ffmpeg`, `git`, and
  [Caddy](https://caddyserver.com/docs/install), which sets up HTTPS for you.
- A C++ compiler and CMake, to build whisper.cpp.

Transcripts are generated in English only.

The steps use `kpod.example.com` for your domain and run everything on one
machine as your own user. Replace the domain wherever it appears.

## Set up

### 1. Install the server

```sh
git clone https://github.com/qingshan/kpod.git ~/kpod
sudo mkdir -p /srv/kpod
sudo chown "$USER" /srv/kpod
cp -r ~/kpod/tools/kpod-transcript/. /srv/kpod/
cd /srv/kpod
npm ci
```

### 2. Build whisper.cpp

```sh
git clone https://github.com/ggerganov/whisper.cpp.git /srv/kpod/whisper.cpp
cd /srv/kpod/whisper.cpp
cmake -B build
cmake --build build -j --config Release
./models/download-ggml-model.sh small.en
cd /srv/kpod
```

### 3. Create the settings

This writes two private files and generates a different random secret for each
use. Run it only once: running it again replaces the secrets, and the Kindle
would need the new ones.

```sh
secret() { openssl rand -hex 24; }
runner_token=$(secret)

sudo install -m 600 -o "$USER" /dev/null /etc/kpod-podcast.env
cat > /etc/kpod-podcast.env <<END
PODCAST_BASE_URL=https://kpod.example.com/youtube
PODCAST_FEED_KEY=$(secret)
PODCAST_ADMIN_TOKEN=$(secret)
PODCAST_DEVICE_TOKEN=$(secret)
PODCAST_CLIENT_TOKEN=$(secret)
PODCAST_RUNNER_TOKEN=$runner_token
END

sudo install -m 600 -o "$USER" /dev/null /etc/kpod-transcript-runner.env
cat > /etc/kpod-transcript-runner.env <<END
KTR_WORKER_URL=http://127.0.0.1:8790
KTR_RUNNER_TOKEN=$runner_token
KTR_WHISPER=/srv/kpod/whisper.cpp/build/bin/whisper-cli
KTR_MODEL=/srv/kpod/whisper.cpp/models/ggml-small.en.bin
END
```

Keep `/youtube` at the end of `PODCAST_BASE_URL`; the Caddy configuration
expects it.

### 4. Start the services

This fills in your user name and the location of Node.js, then starts both
services:

```sh
node_dir=$(dirname "$(command -v node)")
for unit in kpod-podcast kpod-transcript-runner; do
  sed -e "s|^User=.*|User=$USER|" -e "s|^Environment=PATH=|&$node_dir:|" "$unit.service" |
    sudo tee "/etc/systemd/system/$unit.service" >/dev/null
done
sudo systemctl daemon-reload
sudo systemctl enable --now kpod-podcast kpod-transcript-runner
```

Wait a few seconds, then check the publisher. This should print `ok`:

```sh
curl http://127.0.0.1:8790/health
```

### 5. Turn on HTTPS

Add the contents of [Caddyfile](Caddyfile) to `/etc/caddy/Caddyfile` and change
the domain. Then reload Caddy and check again; this should also print `ok`:

```sh
sudo systemctl reload caddy
curl https://kpod.example.com/health
```

### 6. Add your shows

Add a show by its feed address:

```sh
./kpod.sh feeds add 'https://example.com/podcast.xml'
```

Or add every show in an OPML file:

```sh
grep -o 'xmlUrl="[^"]*"' subscriptions.opml | cut -d'"' -f2 | sed 's/&amp;/\&/g' |
  while read -r url; do ./kpod.sh feeds add "$url"; done
```

Then run `./kpod.sh feeds list` to see them.

### 7. Connect the Kindle

```sh
./kpod.sh kindle config
```

This prints `queueUrl`, `queueToken`, and `transcriptApi`. They are private:
anyone who has them can read your feeds, change your queue, and use your server.

1. Connect the Kindle by USB.
2. Add the three settings to `kpod/var/config.json`, keeping any settings
   already there. To keep using your OPML file and only add transcripts, copy
   just `transcriptApi`.
3. Eject and **restart the Kindle**.

To check that it works, open **Explore** in kpod and add an episode. It shows
**Preparing transcript**, then moves to Up next when it is ready.

## Manage it from another computer

`kpod.sh` manages the server on the machine where it runs. To use it from a
checkout on your own computer:

1. Make sure you can log in to the server with an SSH key, as the user from the
   setup steps.
2. In `tools/kpod-transcript`, copy `kpod.local.env.example` to
   `kpod.local.env` and set the server's address. If SSH cannot find `node`, set
   `KPOD_NODE` to its full path.

Your secrets stay on the server. The examples below run in this directory;
`./kpod.sh help` lists every command.

## Update or fix it

To update:

```sh
git -C ~/kpod pull
cp -r ~/kpod/tools/kpod-transcript/. /srv/kpod/
cd /srv/kpod
npm ci
sudo systemctl restart kpod-podcast kpod-transcript-runner
```

Back up `/var/lib/kpod-podcast`, `/etc/kpod-podcast.env`, and
`/etc/kpod-transcript-runner.env`.

| Problem | Try this |
| --- | --- |
| A service does not start | Read its log: `journalctl -u kpod-podcast -n 50` or `journalctl -u kpod-transcript-runner -n 50` |
| The health check works locally but not over HTTPS | Check the domain's DNS, ports 80 and 443, and `journalctl -u caddy` |
| An episode stays on **Preparing transcript** | Run `./kpod.sh transcripts list`, then read the runner's log. Long episodes take a while |
| A transcript failed | `./kpod.sh transcripts retry EPISODE_ID` |
| The Kindle does not show the server's queue | Compare its `config.json` with `./kpod.sh kindle config`, then restart it |

## Manage shows and the queue

```sh
./kpod.sh feeds list
./kpod.sh feeds add 'https://example.com/podcast.xml'
./kpod.sh feeds remove SHOW_ID_OR_URL
./kpod.sh feeds sync
./kpod.sh episodes search 'topic' --show SHOW_ID --limit 20
./kpod.sh queue list
./kpod.sh queue add EPISODE_ID
./kpod.sh queue move EPISODE_ID 1
./kpod.sh queue remove EPISODE_ID
./kpod.sh transcripts list --state error
./kpod.sh transcripts status EPISODE_ID
./kpod.sh transcripts retry EPISODE_ID
./kpod.sh transcripts wait EPISODE_ID
./kpod.sh transcripts show EPISODE_ID > episode.vtt
```

The server checks every show each 15 minutes; `feeds sync` does it now and
reports errors. Removing a show also removes its episodes from search, except
those already in the queue.

A new episode takes position 2 while the first episode is in progress, including
when paused; otherwise it takes position 1. `wait` exits when an item is ready
or fails, after at most one hour. Add a number of seconds to change that.

## Private YouTube podcast

Submit a YouTube video and the server saves its audio, transcribes it, and adds
it to a private feed called **My YouTube Podcast**. Anyone who has a feed, MP3,
or transcript link can open it.

This needs [yt-dlp](https://github.com/yt-dlp/yt-dlp) where the runner is. Download
the program for your machine from its releases page (`yt-dlp_linux`, or
`yt-dlp_linux_aarch64` for ARM), save it as `/srv/kpod/yt-dlp`, and run
`chmod +x /srv/kpod/yt-dlp`.

```sh
./kpod.sh youtube submit 'https://www.youtube.com/watch?v=VIDEO_ID'
./kpod.sh youtube status VIDEO_ID
./kpod.sh youtube wait VIDEO_ID
./kpod.sh youtube retry VIDEO_ID
./kpod.sh youtube list
```

To find these videos in kpod's Explore, add the feed once:

```sh
./kpod.sh feeds add "$(./kpod.sh youtube feed)"
```

If your Kindle uses an OPML file instead of the server's queue, add the address
that `./kpod.sh youtube feed` prints to that file.

Only single videos work, not channels or playlists. Each is limited to six hours
and 500 MiB of audio.

YouTube can require sign-in for some videos or servers. If that happens, export
your YouTube cookies in Netscape format, copy the file to the server, set
`PODCAST_YTDLP_COOKIES=/absolute/path/to/cookies.txt` in
`/etc/kpod-transcript-runner.env`, and restart `kpod-transcript-runner`. Keep that file private and
replace it when it expires.

## Submitted podcast episodes

Submit the web page of a single podcast episode, without following the show:

```sh
./kpod.sh podcast submit 'https://podcasts.example/show/episode'
./kpod.sh podcast list
./kpod.sh podcast status EPISODE_ID
./kpod.sh podcast wait EPISODE_ID
./kpod.sh podcast retry EPISODE_ID
./kpod.sh podcast feed
```

When it is ready, the episode appears in Explore under **My Podcast Episodes**.
The server adds that feed for you. Apple Podcasts links work if they contain an
episode ID (`?i=`). Most other pages need [yt-dlp](#private-youtube-podcast).
The same size limits apply.

## Reference

### Settings

The publisher reads `/etc/kpod-podcast.env`:

| Setting | Meaning |
| --- | --- |
| `PODCAST_BASE_URL` | Public HTTPS address of the publisher, including `/youtube` |
| `PODCAST_FEED_KEY` | Read access to the feeds, media, and search. At least 48 hexadecimal characters |
| `PODCAST_ADMIN_TOKEN` | Submissions and every queue change; used by `kpod.sh` |
| `PODCAST_DEVICE_TOKEN` | Queue changes from the Kindle (`queueToken`) |
| `PODCAST_CLIENT_TOKEN` | Transcript requests from the Kindle |
| `PODCAST_RUNNER_TOKEN` | Claiming jobs and posting results |
| `PODCAST_DATA_DIR` | Data directory. Default: `/var/lib/kpod-podcast` |
| `PODCAST_PORT` | Local port. Default: 8790 |

The runner reads `/etc/kpod-transcript-runner.env`:

| Setting | Meaning |
| --- | --- |
| `KTR_WORKER_URL` | The publisher's address, without `/youtube`. HTTPS unless it is on the same machine |
| `KTR_RUNNER_TOKEN` | Same value as `PODCAST_RUNNER_TOKEN` |
| `KTR_WHISPER`, `KTR_MODEL` | whisper.cpp program and model |
| `PODCAST_YTDLP` | yt-dlp program. Default: `yt-dlp` in the install directory |
| `PODCAST_YTDLP_COOKIES` | Cookie file for yt-dlp |

### Run the runner on a second machine

The publisher can stay on a small server while a faster machine does the work:

1. On the faster machine, do setup steps 1 and 2, and install
   [yt-dlp](#private-youtube-podcast) if you use it.
2. Create only `/etc/kpod-transcript-runner.env` there. Set `KTR_WORKER_URL` to
   `https://kpod.example.com` and copy `KTR_RUNNER_TOKEN` from the first
   machine.
3. Install and start only `kpod-transcript-runner` there.
4. On the first machine, run
   `sudo systemctl disable --now kpod-transcript-runner`.

### Jobs

When an episode is added to the queue, the publisher first tries the timed
transcript advertised by its feed. If there is none, or it fails, a Whisper job
is created. The episode enters `queue.xml` only when its transcript is ready.

`GET /transcript?key=...&url=...` returns `200` with WebVTT when ready, `503`
while pending, and `502` when a job has failed three times. Audio URLs are
deduplicated by SHA-256. A claim lasts 12 hours, longer than the 30-minute
ffmpeg and eight-hour Whisper timeouts. A crashed runner's job becomes claimable
after its lease expires; an old lease cannot overwrite a newer attempt. Failed
attempts retry after five minutes. Successful results expire after 90 days,
errors after one hour; expired entries are removed on the next request. Audio
and temporary WAV files are removed after each attempt.

Submitted videos and episodes use the same claims and retries, after any waiting
transcripts. The runner uploads the finished MP3, then its details and
transcript, and only then does the episode appear in its feed.

The runner fetches any URL an authenticated Kindle sends, so share the client
token only with people you trust. It accepts direct audio URLs and Apple Podcasts
links containing `?i=EPISODE_ID`.

### Queue

The private feed at `$PODCAST_BASE_URL/$PODCAST_FEED_KEY/queue.xml` lists the
prepared episodes. The Kindle searches through `.../queue/search?q=...&show=...`,
which returns up to 100 of the newest matches by show, title, or description,
and lists shows through `.../queue/shows`.

Queue changes need the device or admin token in an `Authorization: Bearer ...`
header; the feed key alone grants read access. kpod checks the queue every 45
seconds, and downloads newly prepared episodes even while playing. It also
reports when playback starts and ends, so the server can place new episodes.

## Develop

```sh
npm ci
npm test
npm run typecheck
```

`npm run podcast` and `npm run runner` start the services with settings from the
current shell. `kpod.sh` reads the file named by `PODCAST_ENV_FILE` instead of
`/etc/kpod-podcast.env` when it is set.

Tests run the HTTP API against real SQLite and stub the downloader and Whisper. `internal/fixtures/` holds the exact feed XML that existing subscribers
rely on. The submitted-episode test needs `ffmpeg` and `ffprobe`.

The author's own installation is described in [DEPLOYMENT.md](DEPLOYMENT.md).
