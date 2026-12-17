// Optional offline test: node --test extensions/social/tests/capture.test.cjs
// Simulate tab selection only. No browser, camera, media file or network.
const assert = require("node:assert/strict");
const test = require("node:test");
const vm = require("node:vm");
const fs = require("node:fs");
const path = require("node:path");

function page(surface = "browser", audio = false, visual = true) {
  const script = fs.readFileSync(path.join(__dirname, "../capture.html"), "utf8")
    .split("<script>")[1].split("</script>")[0]
    .replaceAll("__POST__", "0123456789A")
    .replaceAll("__YOUTUBE__", "true")
    .replaceAll("__VISUAL__", String(visual))
    .replaceAll("__AUDIO__", String(audio));
  const controls = {}, requests = [], starts = [];
  const video = {
    readyState: "live", getSettings: () => ({displaySurface: surface}),
    stop() { this.readyState = "ended"; },
  };
  const stream = {
    getVideoTracks: () => [video], getAudioTracks: () => visual ? [] : ["audio"], getTracks: () => [video],
  };
  const tools = {
    location: {hash: "#secret"}, history: {replaceState() {}},
    document: {
      getElementById: id => controls[id] ??= {remove() {}, append() {}},
      createElement: () => ({play: async () => {}}),
    },
    navigator: {mediaDevices: {getDisplayMedia: async () => stream}},
    MediaStream: class { constructor(tracks) { this.tracks = tracks; } },
    MediaRecorder: class {
      constructor(input, options) {
        if (!visual) {
          assert.deepEqual(input.tracks, ["audio"]);
          assert.equal(options.mimeType, "audio/webm;codecs=opus");
        }
      }
      start() { starts.push(true); this.state = "recording"; }
      stop() { this.state = "inactive"; this.onstop(); }
    },
    addEventListener() {}, setTimeout() {}, AbortSignal,
    fetch: async (url, opts) => {
      assert.equal(opts.headers["X-Session"], "secret");
      requests.push(url);
      return {ok: true, status: 204};
    },
  };
  tools.window = tools;
  vm.runInNewContext(script, tools);
  return {controls, requests, starts, video};
}

test("a preview sends nothing until a second explicit click", async () => {
  const {controls, requests, starts, video} = page();
  await controls.start.onclick();
  assert.equal(controls.open.href, "https://www.youtube.com/watch?v=0123456789A");
  assert.deepEqual(requests, []);
  assert.equal(starts.length, 0);
  controls.confirm.onclick();
  assert.equal(starts.length, 1);
  controls.stop.onclick();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(video.readyState, "ended");
  assert.deepEqual(requests, ["/finish"]);
});

test("cancel, non-tab capture and missing requested audio never start recording", async () => {
  for (const [surface, audio] of [["browser",false], ["monitor",false], ["window",false], ["browser",true]]) {
    const {controls, requests, starts, video} = page(surface, audio);
    await controls.start.onclick();
    if (surface === "browser" && !audio) controls.stop.onclick();
    assert.equal(video.readyState,"ended");
    assert.equal(starts.length,0);
    assert.deepEqual(requests, ["/cancel"]);
  }
});

test("speech-only analysis shares only the audio track with the receiver", async () => {
  const {controls, starts} = page("browser", true, false);
  await controls.start.onclick();
  controls.confirm.onclick();
  assert.equal(starts.length, 1);
  controls.stop.onclick();
});
