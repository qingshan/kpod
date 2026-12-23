# kpod

A podcast player for a jailbroken Kindle. Listen over Bluetooth while the
transcript follows along on the e-ink screen.

![kpod on a Kindle Oasis: player, transcript, queue, and episode search](docs/kpod-demo.gif)

- **Read while you listen.** The current sentence is underlined as it is spoken.
- **Clearer speech.** The Spoken Word equalizer cuts rumble and softens hiss.
- **Plays with the screen off.** The Kindle stays awake only while audio plays.
- **Keeps your place** in every queued episode.
- **Works with your OPML file.** No account or server needed.
- **Does more with [your own server](#optional-run-your-own-server)**, such as
  automatic updates and generated transcripts.

## Will it work on my Kindle?

You need:

- A **jailbroken Kindle with [KPM](https://github.com/KindleModding/KPM)**. kpod
  is built for the `kindlehf` platform and designed for the Kindle Oasis 10th
  generation with firmware 5.16.x. Other models are untested.
- A **Bluetooth speaker or headphones**.
- **Wi-Fi** to download episodes. Downloaded episodes play offline.
- Your podcast subscriptions as an **OPML file**, which most podcast apps can
  export.

kpod plays MP3 episodes only. Other formats are marked `mp3 only`.

## Install

1. In the Kindle's search bar, add the package catalog. You only do this once:

   ```text
   ;kpm add-repo https://kindle.qingshan.dev/repo/manifest.v2.json
   ```

2. Install kpod:

   ```text
   ;kpm install kpod
   ```

3. Pair your speaker or headphones in the Kindle's Bluetooth settings.
4. Open **kpod** from Home.

## Add your podcasts

1. Connect the Kindle to your computer by USB.
2. Copy your OPML file to the `kpod/var` folder on the Kindle drive, and name it
   `subscriptions.opml`.
3. Eject the Kindle and open kpod.
4. Tap **Explore** (the magnifier), then **Check for new episodes**.

kpod adds each show's latest episode to Up next and downloads the queue. The
first check can take a while if you follow many shows.

### Get new episodes

kpod does not check your shows by itself. When you want new episodes, open
**Explore**, tap **All feeds**, then **Check for new episodes**.

You cannot start playback during a check, and you need to pause before starting
one. To end a check early, tap **All feeds**, then **Stop**. The next check
downloads whatever is missing.

### Change your shows

Replace `subscriptions.opml` with a new export, then check for new episodes.
Episodes from shows you removed can still appear in Explore and Up next.

## Listen

Tap the Bluetooth button to connect your speaker, then tap Play. The next
episode in the queue starts when one ends.

| Button | What it does |
| --- | --- |
| Rewind / forward | Skips 15 seconds |
| Play | Plays or pauses |
| Bluetooth | Connects or disconnects your paired speaker |
| Sliders | Turns Spoken Word on or off |
| List (Up next) | Shows the queue; tap again for the transcript |
| Magnifier (Explore) | Finds episodes; tap again for the transcript |
| Arrows (Compact) | Hides the title and progress to fit more transcript |

**Turn pages** with the page buttons or a swipe, in the transcript, queue, and
search results. Turning a transcript page stops it following the audio; tap
**Follow** to catch up.

**Change the queue** in Up next. Tap an episode's number to move it, its play
button to switch to it, or the trash icon to remove it.

**Find episodes** in Explore. Search by episode or show, or tap **All feeds** to
pick one show. Tap **+** to add an episode to the queue.

**Transcripts** appear when the podcast publishes one. For other episodes, your
own server can generate them.

## Optional: run your own server

You do not need a server to listen to podcasts. Here is what one adds:

| | OPML file only | With your server |
| --- | --- | --- |
| New episodes | When you tap **Check for new episodes** | Found every 15 minutes |
| Transcripts | Only if the podcast publishes one | Also generated, in English |
| Changing shows | Replace the OPML file over USB | Run a command on your computer |
| YouTube videos and single episode pages | No | Yes, as private feeds |

You need a Linux machine that can transcribe audio, a domain name, and some
comfort with the command line. The
[server setup guide](tools/kpod-transcript/README.md) covers everything, and
ends by printing the [settings](#settings) to put on your Kindle.

You can also keep your OPML file and use the server only for transcripts:

| Use the server for | Set |
| --- | --- |
| Shows, queue, and transcripts | `queueUrl`, `queueToken`, and `transcriptApi` |
| Transcripts only | `transcriptApi` |

With the server's queue, an episode you add shows **Preparing transcript** and
joins Up next when the transcript is ready. Your OPML file stays on the Kindle
but is not used. To go back to it, clear `queueUrl` and restart the Kindle.

## Settings

Settings are in `kpod/var/config.json` on the Kindle drive. Create the file if
it is missing, and include only the settings you want to change. **Restart the
Kindle** afterward.

```json
{
  "maxEpisodes": 20,
  "queueUrl": "",
  "queueToken": "",
  "transcriptApi": ""
}
```

| Setting | Meaning |
| --- | --- |
| `maxEpisodes` | Stops adding new episodes automatically once the queue is this long, and limits how many downloads are kept. Queued episodes are never deleted. Default: 20 |
| `queueUrl` | Your server's private queue address |
| `queueToken` | Your server's device token, needed to change the queue |
| `transcriptApi` | Your server's transcript address, including its key |

The server addresses and token are private. Do not share this file.

## Update or uninstall

To update, run `;kpm install kpod` again. Your subscriptions, settings, queue,
and downloads are kept.

To uninstall, run `;kpm uninstall kpod`. **This deletes everything in the
Kindle's `kpod` folder**, including subscriptions and downloads. Copy
`kpod/var/` to your computer first if you want to keep them.

## Troubleshooting

| Problem | Try this |
| --- | --- |
| No episodes in Explore or Up next | Turn on Wi-Fi and [check for new episodes](#get-new-episodes). |
| No **Check for new episodes** button | [Update kpod](#update-or-uninstall) to 0.6.29 or later. The button is hidden when you use a server's queue. |
| "no subscriptions yet" | Check that `kpod/var/subscriptions.opml` exists, has exactly that name, and is an OPML export. |
| "shows could not be checked" | Check Wi-Fi and try again. If it keeps happening, a show's address in the OPML file may be out of date. |
| "busy - stop sync before playing" | Wait for the check to finish, or tap **All feeds**, then **Stop**. |
| "Pair a speaker in Kindle settings first." | kpod connects speakers but cannot pair them. Pair yours in Kindle settings. |
| "Could not reach the speaker." | Turn the speaker off and on, and disconnect it from other devices. |
| "No text transcript for this episode." | The podcast does not publish one. [Your own server](#optional-run-your-own-server) can generate it. |
| A changed setting has no effect, or the screen is stuck | Restart the Kindle. |

Still stuck? [Open an issue](https://github.com/qingshan/kpod/issues) with your
Kindle model, firmware version, and the last lines of `kpod/var/sync_log.txt`.
Remove any private addresses from the log first.

## For developers

See the [development guide](docs/development.md) to build, test, and publish
kpod, or to write your own transcript service.

## License

[MIT](LICENSE). The player icons use JetBrains Mono Nerd Font, under the
[SIL Open Font License](kpm/waf/fonts/OFL.txt).
