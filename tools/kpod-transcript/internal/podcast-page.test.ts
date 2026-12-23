import assert from "node:assert/strict";
import test from "node:test";
import { appleEpisodeMetadata, pageMetadata, podcastPageId, podcastPageUrl } from "./podcast-process.ts";

test("podcast episode pages keep a stable ID and extract page metadata", () => {
  const url = podcastPageUrl("https://podcasts.example/episodes/one#player");
  assert.equal(url, "https://podcasts.example/episodes/one");
  assert.match(podcastPageId(url!), /^[a-f0-9]{24}$/);
  assert.equal(podcastPageUrl("http://podcasts.example/episodes/one"), null);
  assert.equal(podcastPageUrl("https://127.0.0.1/episode"), null);
  assert.equal(podcastPageUrl("https://podcasts.apple.com/us/podcast/show/id123"), null);
  const page = pageMetadata(`<meta content="A &amp; B" property="og:title">
    <meta name="description" content="A conversation about podcasts">
    <meta property="og:site_name" content="Example Show">
    <meta property="og:audio" content="https://cdn.example/one.mp3">`);
  assert.deepEqual(page, { title: "A & B", description: "A conversation about podcasts",
    show: "Example Show", audio: "https://cdn.example/one.mp3" });
});

test("Apple episode metadata preserves the episode and show names", () => {
  const html = `<script id="serialized-server-data">[{"episodeOffer":{"contentId":"42",
    "title":"Episode title","duration":123,"streamUrl":"https://cdn.example/episode.mp3",
    "showOffer":{"title":"Actual show"}}}]</script>`;
  assert.deepEqual(appleEpisodeMetadata(html, "42"), { title: "Episode title", show: "Actual show",
    duration: 123, audio: "https://cdn.example/episode.mp3" });
  assert.equal(appleEpisodeMetadata(html, "43"), null);
});
