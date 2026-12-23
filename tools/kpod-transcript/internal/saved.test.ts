import assert from "node:assert/strict";
import { readdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import { runOnce } from "./runner.ts";
import { type Episode, podcast, savedFeed, videoId, youtube } from "./saved.ts";
import { FEED_KEY, testPublisher } from "./test-publisher.ts";

test("single YouTube video URLs are normalized and other inputs rejected", () => {
  assert.equal(videoId("https://www.youtube.com/watch?v=jNQXAC9IVRw&t=3"), "jNQXAC9IVRw");
  assert.equal(videoId("https://youtu.be/jNQXAC9IVRw"), "jNQXAC9IVRw");
  assert.equal(videoId("https://youtube.com.evil.test/watch?v=jNQXAC9IVRw"), null);
  assert.equal(videoId("https://www.youtube.com/playlist?list=PL123"), null);
  assert.equal(videoId("http://www.youtube.com/watch?v=jNQXAC9IVRw"), null);
});

// The fixtures are the feeds published before the two builders were merged; subscribers depend on them.
test("feed XML matches the published format", async () => {
  const origin = "https://kpod.example/private", published = Date.UTC(2026, 9, 10);
  const video = (id: string, rest: Partial<Episode>): Episode => ({ id, title: "Second", description: "", credit: "O'Neil",
    duration: 60, bytes: 2000, published: published - 1000, source: `https://www.youtube.com/watch?v=${id}`, ...rest });
  assert.equal(savedFeed(youtube, [
    video("jNQXAC9IVRw", { title: "A & B <test>", description: "Video & audio", credit: "Me", duration: 19, bytes: 1000, published }),
    video("abcdefghijk", {})
  ], origin), await readFile("internal/fixtures/youtube.xml", "utf8"));
  assert.equal(savedFeed(podcast, [
    { id: "a".repeat(24), title: "A & B", description: "Podcast episode", credit: "Example Show", duration: 77, bytes: 1234,
      published, source: "https://podcasts.example/episodes/one" },
    { id: "b".repeat(24), title: "Second", description: "", credit: "R&D", duration: 60, bytes: 2000,
      published: published - 1000, source: "https://podcasts.example/episodes/two" }
  ], origin), await readFile("internal/fixtures/podcast.xml", "utf8"));
});

for (const [kind, url] of [[youtube, "https://youtu.be/jNQXAC9IVRw"], [podcast, "https://podcasts.example/episodes/one"]] as const) {
  test(`${kind.name} submissions retry, fail after three attempts, and publish when resubmitted`, async t => {
    const { root, db, origin } = await testPublisher(t);
    const { id, source } = kind.parse(url)!;
    const admin = (path: string, init: RequestInit = {}) =>
      fetch(origin + kind.path + path, { ...init, headers: { Authorization: "Bearer admin" } });
    const submit = (page: string) => admin("/submit", { method: "POST", body: JSON.stringify({ url: page }) });
    const status = async () => await (await admin(`/jobs/${id}`)).json() as { state: string; attempts: number; error: string };
    const audio = Buffer.alloc(300_000, 7), vtt = "WEBVTT\n\n00:00.000 --> 00:01.000\nHi\n";
    let failure = "yt-dlp exited 1", bytes = audio.length;
    const work = () => runOnce(origin, "runner", {
      transcribe: async () => { throw new Error("must not run"); },
      submission: async (job, directory) => {
        assert.deepEqual([job.kind, job.id, job.source], [kind.name, id, source]);
        if (failure) throw new Error(failure);
        await writeFile(join(directory, "audio.mp3"), audio);
        return { title: "Title", description: "", credit: "Credit", duration: 5, bytes, source, vtt };
      }
    });
    const due = () => db.exec(`UPDATE ${kind.table} SET next_attempt=0`);
    assert.equal((await submit("https://localhost/x")).status, 400);
    assert.equal((await submit(url)).status, 202);
    assert.equal(await work(), true);
    assert.deepEqual(await status().then(s => [s.state, s.attempts]), ["pending", 1]);
    assert.equal(await work(), false, "waits before retrying");
    due(); failure = ""; bytes = 5;
    await work();
    assert.equal((await status()).error, "Uploaded audio is incomplete");
    due(); failure = "yt-dlp exited 1";
    await work();
    assert.deepEqual(await status().then(s => [s.state, s.attempts, s.error]), ["error", 3, "yt-dlp exited 1"]);
    assert.equal((await fetch(`${origin}/${FEED_KEY}${kind.path}/media/${id}.mp3`)).status, 404);

    failure = ""; bytes = audio.length;
    await submit(url);
    await work();
    assert.deepEqual(await status().then(s => [s.state, s.attempts, s.error]), ["ready", 1, ""]);
    const media = await fetch(`${origin}/${FEED_KEY}${kind.path}/media/${id}.mp3`);
    assert.deepEqual(Buffer.from(await media.arrayBuffer()), audio);
    assert.equal(await (await fetch(`${origin}/${FEED_KEY}${kind.path}/transcripts/${id}.vtt`)).text(), vtt);
    assert.match(await (await fetch(`${origin}/${FEED_KEY}${kind.path}/feed.xml`)).text(), new RegExp(`${kind.name}:${id}`));
    assert.deepEqual((await readdir(join(root, kind.files + "media"))), [`${id}.mp3`]);
    await submit(url);
    assert.equal(await work(), false, "a ready episode is not processed again");
  });
}

test("only the current lease can upload, and a page is given up after three lost leases", async t => {
  const { db, origin } = await testPublisher(t);
  const send = (method: string, path: string, body?: string, token = "runner") =>
    fetch(origin + path, { method, body, headers: { Authorization: `Bearer ${token}` } });
  await send("POST", "/submit", JSON.stringify({ url: "https://youtu.be/jNQXAC9IVRw" }), "admin");
  const first = await (await send("POST", "/jobs/claim")).json() as { lease: string };
  assert.equal((await send("POST", "/jobs/claim")).status, 204);
  db.exec("UPDATE episodes SET next_attempt=0");
  const second = await (await send("POST", "/jobs/claim")).json() as { lease: string };
  const audio = (lease: string, token?: string) => send("PUT", `/result/youtube/jNQXAC9IVRw/audio?lease=${lease}`, "audio", token);
  assert.equal((await audio(second.lease, "client")).status, 401);
  assert.equal((await audio(first.lease)).status, 409);
  assert.equal((await audio(second.lease)).status, 200);
  assert.equal((await send("POST", "/result/youtube/jNQXAC9IVRw", JSON.stringify({ lease: first.lease }))).status, 409);
  db.exec("UPDATE episodes SET next_attempt=0");
  assert.equal((await send("POST", "/jobs/claim")).status, 200);
  db.exec("UPDATE episodes SET next_attempt=0");
  assert.equal((await send("POST", "/jobs/claim")).status, 204);
  assert.equal((db.prepare("SELECT state FROM episodes").get() as { state: string }).state, "error");
});
