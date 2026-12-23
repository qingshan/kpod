# Current deployment

This describes the author's own installation. To set up yours, follow the
[server guide](README.md).

The repository has moved to two services. **Production still runs the earlier
three-service version, with a separate celld transcript API, until the
[cutover](#cutover-from-celld) below is done.** After it, `kpod.qingshan.dev`
runs:

| Service | Host | Unit | State |
| --- | --- | --- | --- |
| Publisher: transcript API, feeds, queue | `outbox` | `kpod-podcast.service` | `/var/lib/kpod-podcast` |
| Whisper runner | `testlab` | `kpod-transcript-runner.service` | transient work in `/srv/kpod-transcript-celld/work` |

The application lives at `/srv/kpod-transcript-celld` on both hosts and uses
Node.js 24.21.0. The publisher listens on `127.0.0.1:8790`. Caddy terminates
HTTPS, routes `/youtube/*` to it with that prefix stripped, and routes
`/health`, `/transcript`, `/jobs/claim`, and `/result/*` to it unchanged.

The runner uses `/srv/kpod-transcript/whisper-cli` and
`/srv/kpod-transcript/ggml-small.en.bin`. Its environment is in
`/etc/kpod-transcript-runner.env`. All publisher credentials, including the
Kindle's client and device tokens, are in `/etc/kpod-podcast.env`. Keep these
files private and out of Git.

The private YouTube, submitted-podcast, and prepared-queue feeds share the
publisher's path key. Their media and transcripts are stored under
`/var/lib/kpod-podcast`. The runner on `testlab` claims submitted media over
HTTPS, as it does transcript jobs, and uploads the finished MP3 and VTT. `outbox`
no longer needs SSH access to `testlab`. Public feed subscriptions, the
playing queue, transcript jobs, and submission state are stored in
`/var/lib/kpod-podcast/podcast.sqlite`.

The Kindle's `queueUrl`, `queueToken`, and `transcriptApi` are in
`/mnt/us/kpod/var/config.json`. The full transcript API URL is also saved at
`/srv/kpod-transcript-celld/kindle-transcript-api.txt` on `outbox` with mode
`0600`. The Kindle retains its OPML, queue progress, and downloaded episodes
under `/mnt/us/kpod/var` and `/mnt/us/kpod/episodes` across package updates.
The Kindle is running the 0.6.25 daemon. Its runtime was updated directly;
KPM's installed-package record still reflects an older catalog release. The
0.6.25 package is built in `dist/` but has not been published to that catalog.

The unit files in this directory are templates. The installed units use
`User=qingshan`, `/srv/kpod-transcript-celld`, and the mise Node.js path; do not
overwrite them with unedited templates.

`kpod.sh` finds `outbox` through the git-ignored `kpod.local.env`. In a new
checkout, create it from `kpod.local.env.example` with `KPOD_HOST=outbox`,
`KPOD_DIR=/srv/kpod-transcript-celld`, and the full Node.js path.

## Operate and verify

```sh
ssh outbox 'systemctl is-active kpod-podcast.service'
ssh testlab 'systemctl is-active kpod-transcript-runner.service'
curl --fail https://kpod.qingshan.dev/health
./tools/kpod-transcript/kpod.sh feeds sync
./tools/kpod-transcript/kpod.sh queue list
```

From this repository, use `kpod.sh podcast submit URL`, `youtube submit URL`,
and their `status` or `wait` commands to follow a job. Run `kpod.sh help` for
the full CLI. A ready submitted podcast episode should appear in **My Podcast
Episodes** and in `episodes search`; its feed enclosure should return MP3
bytes and its transcript should begin with `WEBVTT`.

For an update, copy changed source files to `/srv/kpod-transcript-celld` on the
affected host, run `npm ci` there if dependencies changed, and restart the
affected unit. Preserve both environment files, `yt-dlp`, and
`/var/lib/kpod-podcast`. Build a new Kindle package with `just package <version>` after Kindle code changes;
KPM only reinstalls when the version changes.

## Cutover from celld

1. Wait until no transcript or submission is running (`kpod.sh transcripts
   list --state preparing`, `youtube list --state processing`, `podcast list
   --state processing`). celld's leases are not valid on the publisher, so work
   in progress would be redone.
2. On `outbox`, back up `/etc/kpod-podcast.env`, the Caddyfile, the application
   source, and the database:
   `sqlite3 /var/lib/kpod-podcast/podcast.sqlite ".backup '/path/to/backup.sqlite'"`.
3. In `/etc/kpod-podcast.env`, set `PODCAST_CLIENT_TOKEN` and
   `PODCAST_RUNNER_TOKEN` to the `CLIENT_TOKEN` and `RUNNER_TOKEN` values in
   `.dev.vars`, so the Kindle and runner settings stay valid. The publisher
   refuses to start without them. `PODCAST_TRANSCRIPT_API` is no longer read;
   leave it for rollback. If `PODCAST_YTDLP_COOKIES` is set there, move it to
   `/etc/kpod-transcript-runner.env` on `testlab`. Any `PODCAST_REMOTE`
   settings are no longer read.
4. Copy the source to both hosts, run `npm ci`, and restart
   `kpod-podcast.service`.
5. Point the Caddy API routes at port `8790` and reload Caddy. Restart the
   runner on `testlab`, then stop and disable `kpod-transcript-celld.service`.
6. Check `/health`, `kpod.sh queue list`, and one new transcript end to end.
   Then update the opening paragraph of this file.

celld's cached transcripts are not imported. Prepared queue episodes and
submitted media keep theirs; another episode is transcribed again if the Kindle
asks for it.

To roll back, restore the source, environment file, and Caddyfile, run
`npm ci`, restart the publisher, and start the celld unit. The added
`transcript_jobs` table is harmless to the earlier version. Keep `.dev.vars`,
`bin/celld`, and `/var/lib/kpod-transcript-celld` until the new setup is
verified.

## Older Python service

The previous Python transcript service is disabled. Its application and cache
remain at `/srv/kpod-transcript` and `/var/lib/kpod-transcript`. The previous
Caddy configuration is backed up at
`/etc/caddy/Caddyfile.before-kpod-celld-20261009` on `outbox`. A rollback must
restore only the `kpod.qingshan.dev` transcript routes to port `8777` so later
Caddy changes are not lost.
