import { describe, it, expect, vi, beforeEach } from "vitest";
import { createPlaybackEngine, resolveHtml5Src } from "../utils/playbackEngine";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn((cmd: string) => {
    if (cmd === "mpv_get_status") {
      return Promise.resolve({
        available: false,
        initialized: false,
        library_path: null,
        api_version: null,
        vo: null,
        hwdec: null,
        wid_attached: false,
        error: "not installed",
      });
    }
    return Promise.resolve(null);
  }),
  convertFileSrc: vi.fn((p: string) => `asset://${p}`),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
}));

describe("playbackEngine", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    delete (window as any).__TAURI_INTERNALS__;
  });

  it("resolves stream URLs, library video IDs, and local paths cleanly", () => {
    expect(resolveHtml5Src("https://example.com/live.m3u8")).toBe(
      "https://example.com/live.m3u8",
    );
    expect(
      resolveHtml5Src("/unused.mp4", { videoId: "abc123", extension: "mkv" }),
    ).toBe("http://127.0.0.1:1422/Videos/abc123.mkv");
    expect(resolveHtml5Src("/tmp/movie.mkv")).toBe("/tmp/movie.mkv");
  });

  it("falls back gracefully to html5 backend when libmpv is unavailable", async () => {
    const engine = createPlaybackEngine();
    const res = await engine.init({ preferMpv: true });
    expect(res.backend).toBe("html5");
    expect(engine.getBackend()).toBe("html5");

    await engine.setVolume(150);
    expect(engine.getState().volume).toBe(150);

    await engine.setRate(2.0);
    expect(engine.getState().speed).toBe(2.0);

    await engine.setAbLoop("a", 12);
    await engine.setAbLoop("b", 24);
    expect(engine.getState().abLoopA).toBe(12);
    expect(engine.getState().abLoopB).toBe(24);
    await engine.setAbLoop("clear");
    expect(engine.getState().abLoopA).toBeNull();
    expect(engine.getState().abLoopB).toBeNull();

    await engine.dispose();
  });

  it("uses loopback stream server for local files on html5 backend inside Tauri", async () => {
    const { invoke } = await import("@tauri-apps/api/core");
    (invoke as any).mockImplementation((cmd: string) => {
      if (cmd === "mpv_get_status") {
        return Promise.resolve({
          available: false,
          initialized: false,
          library_path: null,
          api_version: null,
          vo: null,
          hwdec: null,
          wid_attached: false,
          error: "not installed",
        });
      }
      if (cmd === "register_standalone_media_url") {
        return Promise.resolve("http://127.0.0.1:54321/stream/tok/1");
      }
      return Promise.resolve(null);
    });
    (window as any).__TAURI_INTERNALS__ = {};

    const video = document.createElement("video");
    video.play = vi.fn().mockResolvedValue(undefined);
    video.load = vi.fn();

    const engine = createPlaybackEngine();
    await engine.init({ preferMpv: true, htmlVideoEl: video });
    await engine.loadSource("C:\\Users\\GHOST\\Downloads\\Video\\gemini_generated_video_f5b15086.mp4");

    expect(invoke).toHaveBeenCalledWith("register_standalone_media_url", {
      path: "C:\\Users\\GHOST\\Downloads\\Video\\gemini_generated_video_f5b15086.mp4",
    });
    expect(video.src).toBe("http://127.0.0.1:54321/stream/tok/1");
    expect(video.load).toHaveBeenCalled();
    expect(video.play).toHaveBeenCalled();

    // Verify error listener clears buffering and sets actionable error message
    video.dispatchEvent(new Event("error"));
    expect(engine.getState().buffering).toBe(false);
    expect(engine.getState().error).toBeTruthy();

    await engine.dispose();
  });
});
