import {
  createSignal,
  createMemo,
  createEffect,
  onMount,
  onCleanup,
  Show,
  For,
} from "solid-js";
import { useNavigate } from "@solidjs/router";
import { invoke } from "@tauri-apps/api/core";
import { listen, UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  createPlaybackEngine,
  PlaybackBackend,
  MpvTrack,
  MpvChapter,
  MpvMediaInfo,
} from "../utils/playbackEngine";
import { addToast } from "../store";
import "./StandalonePlayer.css";

const SPEEDS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2, 3, 4];
const ASPECTS = ["auto", "16:9", "4:3", "21:9", "1:1"];
const EQ_LABELS = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
const EQ_PRESETS: Record<string, number[]> = {
  Flat: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
  "Bass Boost": [6, 5, 4, 2, 0, 0, 0, 0, 1, 2],
  Vocal: [-2, -1, 0, 2, 4, 4, 3, 1, 0, -1],
  Cinema: [4, 3, 1, 0, -1, 0, 2, 3, 4, 3],
};

type ActivePopover = null | "speed" | "tracks" | "chapters" | "video";

function formatClock(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) return "0:00";
  const s = Math.floor(sec);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${String(r).padStart(2, "0")}`;
  return `${m}:${String(r).padStart(2, "0")}`;
}

function fileBasename(path: string): string {
  return path.split(/[\\/]/).pop() || path;
}

export default function StandalonePlayer() {
  const navigate = useNavigate();
  const win = getCurrentWindow();
  const engine = createPlaybackEngine();

  let fallbackVideoRef: HTMLVideoElement | undefined;
  let rootRef: HTMLDivElement | undefined;
  let seekRef: HTMLDivElement | undefined;
  let hideTimer: number | undefined;
  let osdTimer: number | undefined;
  let unlistenExternal: UnlistenFn | undefined;
  let unlistenDragDrop: UnlistenFn | undefined;
  let unsubEngine: (() => void) | undefined;

  const [backend, setBackend] = createSignal<PlaybackBackend>("html5");
  const [surfaceActive, setSurfaceActive] = createSignal(false);
  const [installingMpv, setInstallingMpv] = createSignal(false);
  const [mediaSource, setMediaSource] = createSignal<string | null>(null);
  const [title, setTitle] = createSignal<string>("Standalone Player");
  const [timePos, setTimePos] = createSignal(0);
  const [duration, setDuration] = createSignal(0);
  const [paused, setPaused] = createSignal(true);
  const [buffering, setBuffering] = createSignal(false);
  const [playbackError, setPlaybackError] = createSignal<string | null>(null);
  const [volume, setVolume] = createSignal(100);
  const [muted, setMuted] = createSignal(false);
  const [speed, setSpeed] = createSignal(1);
  const [abLoopA, setAbLoopA] = createSignal<number | null>(null);
  const [abLoopB, setAbLoopB] = createSignal<number | null>(null);
  const [controlsVisible, setControlsVisible] = createSignal(true);
  const [activePopover, setActivePopover] = createSignal<ActivePopover>(null);
  const [videoTab, setVideoTab] = createSignal<"picture" | "transform" | "eq">("picture");
  const [alwaysOnTop, setAlwaysOnTop] = createSignal(false);
  const [isFullscreen, setIsFullscreen] = createSignal(false);
  const [dragHover, setDragHover] = createSignal(false);
  const [osdText, setOsdText] = createSignal<string | null>(null);
  const [hoverTime, setHoverTime] = createSignal<number | null>(null);
  const [hoverX, setHoverX] = createSignal(0);

  const [tracks, setTracks] = createSignal<MpvTrack[]>([]);
  const [chapters, setChapters] = createSignal<MpvChapter[]>([]);
  const [mediaInfo, setMediaInfo] = createSignal<MpvMediaInfo | null>(null);
  const [subVisible, setSubVisible] = createSignal(true);
  const [subDelay, setSubDelay] = createSignal(0);
  const [subSize, setSubSize] = createSignal(55);
  const [secondarySid, setSecondarySid] = createSignal<string>("no");
  const [audioDelay, setAudioDelay] = createSignal(0);
  const [audioNorm, setAudioNorm] = createSignal(false);

  const [aspect, setAspect] = createSignal("auto");
  const [rotation, setRotation] = createSignal(0);
  const [hflip, setHflip] = createSignal(false);
  const [vflip, setVflip] = createSignal(false);
  const [zoom, setZoom] = createSignal(0);
  const [deinterlace, setDeinterlace] = createSignal<"auto" | "yes" | "no">("no");
  const [brightness, setBrightness] = createSignal(0);
  const [contrast, setContrast] = createSignal(0);
  const [gamma, setGamma] = createSignal(0);
  const [saturation, setSaturation] = createSignal(0);
  const [hue, setHue] = createSignal(0);
  const [sharpen, setSharpen] = createSignal(0);
  const [denoise, setDenoise] = createSignal(0);
  const [eqGains, setEqGains] = createSignal<number[]>([0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);

  const audioTracks = createMemo(() => tracks().filter((t) => t.type === "audio"));
  const subTracks = createMemo(() => tracks().filter((t) => t.type === "sub"));
  const progressPct = createMemo(() =>
    duration() > 0 ? Math.min(100, (timePos() / duration()) * 100) : 0,
  );
  const abRangeStyle = createMemo(() => {
    const a = abLoopA();
    const b = abLoopB();
    const d = duration();
    if (a === null || b === null || d <= 0 || b <= a) return null;
    return {
      left: `${(a / d) * 100}%`,
      width: `${((b - a) / d) * 100}%`,
    };
  });

  const flashOsd = (msg: string) => {
    setOsdText(msg);
    if (osdTimer) window.clearTimeout(osdTimer);
    osdTimer = window.setTimeout(() => setOsdText(null), 1600);
  };

  const resetHideTimer = () => {
    setControlsVisible(true);
    if (hideTimer) window.clearTimeout(hideTimer);
    if (!paused() && !activePopover()) {
      hideTimer = window.setTimeout(() => setControlsVisible(false), 2600);
    }
  };

  const emitTestStatus = async (extra?: Record<string, unknown>) => {
    if (typeof window === "undefined" || !(window as any).__TAURI_INTERNALS__) return;
    try {
      const mpvStatus = engine.getMpvStatus();
      const surf = engine.getSurfaceResult();
      const info = mediaInfo();
      await invoke("mpv_write_test_status", {
        payload: {
          backend: backend(),
          surface_active: surfaceActive(),
          mpv_status: mpvStatus,
          surface: surf,
          media_info: info,
          track_count: tracks().length,
          sub_track_count: tracks().filter((t) => t.type === "sub").length,
          audio_track_count: tracks().filter((t) => t.type === "audio").length,
          time_pos: timePos(),
          duration: duration(),
          paused: paused(),
          error: playbackError(),
          ...extra,
        },
      });
    } catch {
      // Optional test hook
    }
  };

  const refreshMetadata = async () => {
    if (backend() !== "mpv") {
      await emitTestStatus();
      return;
    }
    try {
      const [t, c, info] = await Promise.all([
        engine.getTracks(),
        engine.getChapters(),
        engine.getMediaInfo(),
      ]);
      setTracks(t);
      setChapters(c);
      setMediaInfo(info);
      if (info?.media_title) setTitle(info.media_title);
      await emitTestStatus();
    } catch {
      // Non-fatal
    }
  };

  const handleInstallLibmpv = async () => {
    if (installingMpv()) return;
    setInstallingMpv(true);
    flashOsd("Installing libmpv...");
    try {
      await invoke<string>("mpv_install_binary");
      addToast("libmpv installed! Switching playback engine...", "success");
      const current = mediaSource();
      const initRes = await engine.init({
        preferMpv: true,
        attachNativeSurface: true,
        htmlVideoEl: fallbackVideoRef,
      });
      setBackend(initRes.backend);
      if (initRes.backend === "mpv" && initRes.surface?.attached) {
        setSurfaceActive(true);
        document.documentElement.classList.add("mpv-surface-active");
      }
      if (current) {
        await loadMedia(current);
      }
    } catch (err) {
      addToast(`libmpv install: ${String(err)}`, "error");
    } finally {
      setInstallingMpv(false);
    }
  };

  const loadMedia = async (source: string) => {
    setPlaybackError(null);
    setMediaSource(source);
    setTitle(fileBasename(source));
    try {
      await engine.loadSource(source);
      if (typeof window !== "undefined" && (window as any).__TAURI_INTERNALS__) {
        invoke("update_media_metadata", {
          title: fileBasename(source),
          artist: "ViveStream Standalone",
        }).catch(() => {});
      }
      window.setTimeout(refreshMetadata, 350);
    } catch (err) {
      addToast(`Failed to load media: ${String(err)}`, "error");
    }
  };

  const handleOpenFileDialog = async () => {
    try {
      const selected = await openDialog({
        multiple: false,
        title: "Open Media File",
        filters: [
          {
            name: "Media Files",
            extensions: [
              "mp4", "mkv", "webm", "avi", "mov", "m4v", "wmv", "flv", "ts", "m2ts",
              "mpg", "mpeg", "ogv", "mp3", "flac", "m4a", "aac", "opus", "ogg",
              "wav", "wma", "mka", "m3u", "m3u8",
            ],
          },
        ],
      });
      if (typeof selected === "string" && selected) {
        await loadMedia(selected);
      }
    } catch {
      // Dialog cancelled or unavailable in tests
    }
  };

  const handleAddExternalSub = async () => {
    try {
      const selected = await openDialog({
        multiple: false,
        title: "Load Subtitle File",
        filters: [{ name: "Subtitles", extensions: ["srt", "ass", "ssa", "vtt", "sub"] }],
      });
      if (typeof selected === "string" && selected) {
        await engine.addExternalSub(selected, true);
        flashOsd(`Loaded ${fileBasename(selected)}`);
        window.setTimeout(refreshMetadata, 250);
      }
    } catch {
      // Cancelled
    }
  };

  const handleOpenHub = async () => {
    document.documentElement.classList.remove("mpv-surface-active");
    setSurfaceActive(false);
    await engine.detachSurface();
    try {
      await invoke("clear_startup_media");
      await invoke("ensure_hub_initialized");
    } catch {
      // Ignore outside Tauri
    }
    navigate("/", { replace: true });
  };

  const toggleFullscreen = async () => {
    const next = !isFullscreen();
    try {
      await win.setFullscreen(next);
      setIsFullscreen(next);
    } catch {
      if (!document.fullscreenElement) {
        await rootRef?.requestFullscreen?.().catch(() => {});
        setIsFullscreen(true);
      } else {
        await document.exitFullscreen?.().catch(() => {});
        setIsFullscreen(false);
      }
    }
  };

  const toggleAlwaysOnTop = async () => {
    const next = !alwaysOnTop();
    try {
      await win.setAlwaysOnTop(next);
      setAlwaysOnTop(next);
      flashOsd(next ? "Always on top: ON" : "Always on top: OFF");
    } catch {
      // Unsupported outside Tauri
    }
  };

  const cycleAbLoop = async () => {
    if (abLoopA() === null) {
      await engine.setAbLoop("a");
      flashOsd(`Loop A: ${formatClock(timePos())}`);
    } else if (abLoopB() === null) {
      await engine.setAbLoop("b");
      flashOsd(`Loop A-B: ${formatClock(abLoopA()!)} - ${formatClock(timePos())}`);
    } else {
      await engine.setAbLoop("clear");
      flashOsd("A-B Loop cleared");
    }
  };

  const handleScreenshot = async () => {
    const saved = await engine.screenshot();
    if (saved) {
      flashOsd("Screenshot saved");
      addToast(`Saved screenshot: ${saved}`, "success");
    } else {
      flashOsd("Screenshot unavailable");
    }
  };

  const handleSeekClick = (e: MouseEvent) => {
    if (!seekRef || duration() <= 0) return;
    const rect = seekRef.getBoundingClientRect();
    const ratio = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
    engine.seek(ratio * duration(), "absolute");
  };

  const handleSeekHover = (e: MouseEvent) => {
    if (!seekRef || duration() <= 0) return;
    const rect = seekRef.getBoundingClientRect();
    const x = Math.max(0, Math.min(rect.width, e.clientX - rect.left));
    setHoverX(x);
    setHoverTime((x / rect.width) * duration());
  };

  const applyColorAdjust = (patch: Partial<{
    brightness: number; contrast: number; gamma: number; saturation: number; hue: number;
  }>) => {
    if (patch.brightness !== undefined) setBrightness(patch.brightness);
    if (patch.contrast !== undefined) setContrast(patch.contrast);
    if (patch.gamma !== undefined) setGamma(patch.gamma);
    if (patch.saturation !== undefined) setSaturation(patch.saturation);
    if (patch.hue !== undefined) setHue(patch.hue);
    engine.setColorAdjust(patch);
  };

  const resetPicture = () => {
    setBrightness(0); setContrast(0); setGamma(0); setSaturation(0); setHue(0);
    setSharpen(0); setDenoise(0); setDeinterlace("no");
    engine.setColorAdjust({ brightness: 0, contrast: 0, gamma: 0, saturation: 0, hue: 0 });
    engine.setSharpen(0);
    engine.setDenoise(0);
    engine.setDeinterlace("no");
    flashOsd("Picture reset");
  };

  const updateEqBand = (idx: number, val: number) => {
    const next = eqGains().slice();
    next[idx] = val;
    setEqGains(next);
    engine.setAudioEq(next);
  };

  const handleKeyDown = (e: KeyboardEvent) => {
    const target = e.target as HTMLElement | null;
    if (target && ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName)) return;

    resetHideTimer();
    const key = e.key.toLowerCase();

    if (key === " " || key === "k") {
      e.preventDefault();
      engine.togglePause();
    } else if (key === "f") {
      e.preventDefault();
      toggleFullscreen();
    } else if (key === "m") {
      e.preventDefault();
      const next = !muted();
      engine.setMute(next);
      flashOsd(next ? "Muted" : `Volume ${Math.round(volume())}%`);
    } else if (e.key === "ArrowLeft") {
      e.preventDefault();
      const delta = e.shiftKey ? -30 : -5;
      engine.seek(delta, "relative");
      flashOsd(`${delta}s`);
    } else if (e.key === "ArrowRight") {
      e.preventDefault();
      const delta = e.shiftKey ? 30 : 5;
      engine.seek(delta, "relative");
      flashOsd(`+${delta}s`);
    } else if (key === "j") {
      e.preventDefault();
      engine.seek(-10, "relative");
      flashOsd("-10s");
    } else if (key === "l") {
      e.preventDefault();
      engine.seek(10, "relative");
      flashOsd("+10s");
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      const next = Math.min(200, volume() + 5);
      engine.setVolume(next);
      flashOsd(`Volume ${Math.round(next)}%`);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      const next = Math.max(0, volume() - 5);
      engine.setVolume(next);
      flashOsd(`Volume ${Math.round(next)}%`);
    } else if (e.key === "[") {
      e.preventDefault();
      const next = Math.max(0.25, Math.round((speed() - 0.25) * 100) / 100);
      engine.setRate(next);
      flashOsd(`Speed ${next}x`);
    } else if (e.key === "]") {
      e.preventDefault();
      const next = Math.min(4, Math.round((speed() + 0.25) * 100) / 100);
      engine.setRate(next);
      flashOsd(`Speed ${next}x`);
    } else if (key === "s") {
      e.preventDefault();
      handleScreenshot();
    } else if (key === "v") {
      e.preventDefault();
      const next = !subVisible();
      setSubVisible(next);
      engine.setSubVisibility(next);
      flashOsd(next ? "Subtitles: ON" : "Subtitles: OFF");
    } else if (e.key === ".") {
      e.preventDefault();
      engine.frameStep();
      flashOsd("Frame +1");
    } else if (e.key === ",") {
      e.preventDefault();
      engine.frameBackStep();
      flashOsd("Frame -1");
    } else if (e.key === "Escape") {
      if (activePopover()) {
        setActivePopover(null);
      } else if (isFullscreen()) {
        toggleFullscreen();
      }
    }
  };

  // Start auto-hide timer once playback begins (not only on mousemove)
  createEffect(() => {
    if (!paused() && !activePopover()) {
      resetHideTimer();
    } else if (paused()) {
      if (hideTimer) window.clearTimeout(hideTimer);
      setControlsVisible(true);
    }
  });

  onMount(async () => {
    unsubEngine = engine.subscribe((s) => {
      setBackend(s.backend);
      setTimePos(s.timePos);
      setDuration(s.duration);
      setPaused(s.paused);
      setBuffering(s.buffering);
      setPlaybackError(s.error);
      setVolume(s.volume);
      setMuted(s.mute);
      setSpeed(s.speed);
      setAbLoopA(s.abLoopA);
      setAbLoopB(s.abLoopB);
      if (s.mediaTitle) setTitle(s.mediaTitle);
      if (s.tracksDirty || s.chaptersDirty) {
        refreshMetadata();
      }
    });

    const initRes = await engine.init({
      preferMpv: true,
      attachNativeSurface: true,
      htmlVideoEl: fallbackVideoRef,
    });
    setBackend(initRes.backend);
    if (initRes.backend === "mpv" && initRes.surface?.attached) {
      setSurfaceActive(true);
      document.documentElement.classList.add("mpv-surface-active");
    } else if (initRes.surface?.note && initRes.backend === "mpv") {
      flashOsd(initRes.surface.surface_mode);
    }

    try {
      const initial = await invoke<string | null>("get_startup_media");
      if (initial) {
        await loadMedia(initial);
      }
    } catch {
      // Running outside Tauri (tests/browser)
    }

    if (typeof window !== "undefined" && (window as any).__TAURI_INTERNALS__) {
      unlistenExternal = await listen<string>("open-external-media", (event) => {
        if (event.payload) loadMedia(event.payload);
      });
      const currentWin = win as any;
      if (typeof currentWin.onDragDropEvent === "function") {
        unlistenDragDrop = await currentWin.onDragDropEvent((event: any) => {
          if (event.payload?.type === "over") setDragHover(true);
          else if (event.payload?.type === "leave") setDragHover(false);
          else if (event.payload?.type === "drop") {
            setDragHover(false);
            const dropped = event.payload.paths?.[0];
            if (dropped) loadMedia(dropped);
          }
        });
      }
    }

    window.addEventListener("keydown", handleKeyDown);
    resetHideTimer();
  });

  onCleanup(() => {
    if (hideTimer) window.clearTimeout(hideTimer);
    if (osdTimer) window.clearTimeout(osdTimer);
    window.removeEventListener("keydown", handleKeyDown);
    unlistenExternal?.();
    unlistenDragDrop?.();
    unsubEngine?.();
    document.documentElement.classList.remove("mpv-surface-active");
    engine.dispose();
  });

  return (
    <div
      ref={rootRef}
      class={`standalone-player-root ${surfaceActive() ? "mpv-surface-active" : ""} ${!controlsVisible() ? "controls-hidden" : ""}`}
      onMouseMove={resetHideTimer}
      onDragOver={(e) => {
        e.preventDefault();
        setDragHover(true);
      }}
      onDragLeave={() => setDragHover(false)}
      onDrop={(e) => {
        e.preventDefault();
        setDragHover(false);
        const f = e.dataTransfer?.files?.[0] as (File & { path?: string }) | undefined;
        if (f?.path) {
          loadMedia(f.path);
        } else if (f) {
          loadMedia(URL.createObjectURL(f));
        }
      }}
    >
      {/* Video Surface Layer */}
      <div
        class="standalone-video-host"
        onClick={() => {
          if (activePopover()) setActivePopover(null);
          else if (mediaSource()) engine.togglePause();
        }}
        onDblClick={toggleFullscreen}
      >
        <Show when={backend() === "html5"}>
          <video
            ref={fallbackVideoRef}
            class="standalone-fallback-video"
            autoplay
            playsinline
          />
        </Show>

        <Show when={playbackError()}>
          <div class="standalone-empty-state" style={{ position: "absolute", background: "rgba(0,0,0,0.78)", "border-radius": "14px", "max-width": "480px" }}>
            <i class="ph ph-warning-circle" style={{ color: "#f87171", opacity: 1 }} />
            <div style={{ "font-size": "14px", "font-weight": 600 }}>{playbackError()}</div>
            <div style={{ display: "flex", gap: "8px" }}>
              <Show when={mediaSource()}>
                <button type="button" class="standalone-hub-btn" onClick={() => loadMedia(mediaSource()!)}>
                  <i class="ph ph-arrow-clockwise" /> Retry
                </button>
              </Show>
              <button type="button" class="standalone-hub-btn" onClick={handleOpenFileDialog}>
                <i class="ph ph-folder-open" /> Open Another File
              </button>
            </div>
          </div>
        </Show>

        <Show when={!mediaSource() && !playbackError()}>
          <div class="standalone-empty-state">
            <i class="ph ph-film-strip" />
            <div>Drop a video, audio file, or playlist here</div>
            <button type="button" class="standalone-hub-btn" onClick={handleOpenFileDialog}>
              <i class="ph ph-folder-open" /> Open Media
            </button>
          </div>
        </Show>
      </div>

      <Show when={dragHover()}>
        <div class="standalone-drop-overlay">
          <i class="ph ph-file-video" style={{ "font-size": "42px" }} />
          <span>Drop to play immediately</span>
        </div>
      </Show>

      <Show when={buffering()}>
        <div class="standalone-buffering">
          <i class="ph ph-spinner spinIcon" />
        </div>
      </Show>

      <Show when={osdText()}>
        <div class="standalone-osd-pill">{osdText()}</div>
      </Show>

      {/* Auto-hiding Floating Top Bar */}
      <header class={`standalone-topbar ${!controlsVisible() ? "hidden" : ""}`}>
        <div class="standalone-topbar-left" data-tauri-drag-region>
          <button
            type="button"
            class="standalone-hub-btn"
            onClick={handleOpenHub}
            title="Open ViveStream Hub & Downloader"
          >
            <i class="ph ph-arrow-left" />
            <span>Back to Hub</span>
          </button>
          <div class="standalone-title-wrap" data-tauri-drag-region>
            <span class="standalone-title">{title()}</span>
            <span class={`standalone-badge ${backend() === "mpv" ? "mpv" : ""}`}>
              {backend() === "mpv" ? "libmpv" : "HTML5"}
            </span>
            <Show when={backend() === "html5" && typeof window !== "undefined" && !!(window as any).__TAURI_INTERNALS__}>
              <button
                type="button"
                class="standalone-hub-btn"
                style={{ padding: "2px 9px", "font-size": "10px" }}
                onClick={handleInstallLibmpv}
                disabled={installingMpv()}
                title="Download and enable libmpv for MKV, HEVC, HDR, ASS subtitles, and audio EQ"
              >
                {installingMpv() ? "Installing libmpv..." : "Enable libmpv"}
              </button>
            </Show>
            <Show when={mediaInfo()?.width && mediaInfo()?.height}>
              <span class="standalone-badge">
                {mediaInfo()!.width}×{mediaInfo()!.height}
              </span>
            </Show>
            <Show when={mediaInfo()?.video_codec}>
              <span class="standalone-badge">{mediaInfo()!.video_codec}</span>
            </Show>
            <Show when={mediaInfo()?.is_hdr}>
              <span class="standalone-badge hdr">HDR</span>
            </Show>
          </div>
        </div>

        <div class="standalone-win-controls">
          <button
            type="button"
            class={`standalone-icon-btn ${alwaysOnTop() ? "active" : ""}`}
            onClick={toggleAlwaysOnTop}
            title="Always on Top"
            aria-label="Always on Top"
          >
            <i class={alwaysOnTop() ? "ph-fill ph-push-pin" : "ph ph-push-pin"} />
          </button>
          <button type="button" class="standalone-icon-btn" onClick={() => win.minimize()} title="Minimize" aria-label="Minimize">
            <i class="ph ph-minus" />
          </button>
          <button type="button" class="standalone-icon-btn" onClick={() => win.toggleMaximize()} title="Maximize" aria-label="Maximize">
            <i class="ph ph-square" />
          </button>
          <button type="button" class="standalone-icon-btn close" onClick={() => win.close()} title="Close" aria-label="Close">
            <i class="ph ph-x" />
          </button>
        </div>
      </header>

      {/* Popovers */}
      <Show when={activePopover() === "speed"}>
        <div class="standalone-popover">
          <div class="standalone-popover-header">
            <span>Playback Speed (pitch preserved)</span>
            <button type="button" class="standalone-icon-btn" onClick={() => setActivePopover(null)}>
              <i class="ph ph-x" />
            </button>
          </div>
          <div class="standalone-speed-grid">
            <For each={SPEEDS}>
              {(s) => (
                <button
                  type="button"
                  class={`standalone-chip ${Math.abs(speed() - s) < 0.01 ? "active" : ""}`}
                  onClick={() => {
                    engine.setRate(s);
                    flashOsd(`Speed ${s}x`);
                  }}
                >
                  {s}x
                </button>
              )}
            </For>
          </div>
        </div>
      </Show>

      <Show when={activePopover() === "tracks"}>
        <div class="standalone-popover">
          <div class="standalone-popover-header">
            <span>Audio & Subtitles</span>
            <button type="button" class="standalone-icon-btn" onClick={() => setActivePopover(null)}>
              <i class="ph ph-x" />
            </button>
          </div>

          <div class="standalone-section-label">Audio Tracks</div>
          <div class="standalone-track-list">
            <Show
              when={audioTracks().length > 0}
              fallback={<div style={{ "font-size": "12px", opacity: 0.6 }}>Default audio track</div>}
            >
              <For each={audioTracks()}>
                {(t) => (
                  <button
                    type="button"
                    class={`standalone-track-item ${t.selected ? "active" : ""}`}
                    onClick={() => {
                      engine.setAudioTrack(String(t.id));
                      window.setTimeout(refreshMetadata, 150);
                    }}
                  >
                    <span>{t.title || t.lang || `Audio #${t.id}`}</span>
                    <span style={{ opacity: 0.65 }}>{t.codec || ""}</span>
                  </button>
                )}
              </For>
            </Show>
          </div>
          <div class="standalone-delay-row">
            <span>Audio Delay</span>
            <div class="standalone-chip-row">
              <button type="button" class="standalone-chip" onClick={() => {
                const v = Math.round((audioDelay() - 0.05) * 100) / 100;
                setAudioDelay(v); engine.setAudioDelay(v);
              }}>-50ms</button>
              <span style={{ "font-size": "11px", "align-self": "center" }}>{Math.round(audioDelay() * 1000)}ms</span>
              <button type="button" class="standalone-chip" onClick={() => {
                const v = Math.round((audioDelay() + 0.05) * 100) / 100;
                setAudioDelay(v); engine.setAudioDelay(v);
              }}>+50ms</button>
            </div>
          </div>
          <button
            type="button"
            class={`standalone-chip ${audioNorm() ? "active" : ""}`}
            onClick={async () => {
              const next = await engine.toggleAudioNormalize();
              setAudioNorm(next);
              flashOsd(next ? "Audio normalize: ON" : "Audio normalize: OFF");
            }}
          >
            Audio Normalization: {audioNorm() ? "ON" : "OFF"}
          </button>

          <div class="standalone-section-label">Subtitles</div>
          <div class="standalone-track-list">
            <button
              type="button"
              class={`standalone-track-item ${!subVisible() ? "active" : ""}`}
              onClick={() => {
                setSubVisible(false);
                engine.setSubTrack("no");
                engine.setSubVisibility(false);
              }}
            >
              <span>Off</span>
            </button>
            <For each={subTracks()}>
              {(t) => (
                <button
                  type="button"
                  class={`standalone-track-item ${subVisible() && t.selected ? "active" : ""}`}
                  onClick={() => {
                    setSubVisible(true);
                    engine.setSubTrack(String(t.id));
                    engine.setSubVisibility(true);
                    window.setTimeout(refreshMetadata, 150);
                  }}
                >
                  <span>{t.title || t.lang || `Sub #${t.id}`}</span>
                  <span style={{ opacity: 0.65 }}>{t.codec || ""}</span>
                </button>
              )}
            </For>
          </div>

          <Show when={subTracks().length > 1}>
            <div class="standalone-section-label">Secondary Subtitle (Dual)</div>
            <div class="standalone-chip-row">
              <button
                type="button"
                class={`standalone-chip ${secondarySid() === "no" ? "active" : ""}`}
                onClick={() => {
                  setSecondarySid("no");
                  engine.setSecondarySubTrack("no");
                }}
              >
                None
              </button>
              <For each={subTracks()}>
                {(t) => (
                  <button
                    type="button"
                    class={`standalone-chip ${secondarySid() === String(t.id) ? "active" : ""}`}
                    onClick={() => {
                      const id = String(t.id);
                      setSecondarySid(id);
                      engine.setSecondarySubTrack(id);
                    }}
                  >
                    {t.lang || t.title || `#${t.id}`}
                  </button>
                )}
              </For>
            </div>
          </Show>

          <div class="standalone-delay-row">
            <span>Sub Delay</span>
            <div class="standalone-chip-row">
              <button type="button" class="standalone-chip" onClick={() => {
                const v = Math.round((subDelay() - 0.05) * 100) / 100;
                setSubDelay(v); engine.setSubDelay(v);
              }}>-50ms</button>
              <span style={{ "font-size": "11px", "align-self": "center" }}>{Math.round(subDelay() * 1000)}ms</span>
              <button type="button" class="standalone-chip" onClick={() => {
                const v = Math.round((subDelay() + 0.05) * 100) / 100;
                setSubDelay(v); engine.setSubDelay(v);
              }}>+50ms</button>
            </div>
          </div>

          <div class="standalone-slider-row">
            <span>Sub Size</span>
            <input
              type="range"
              min="24"
              max="100"
              value={subSize()}
              onInput={(e) => {
                const val = Number(e.currentTarget.value);
                setSubSize(val);
                engine.setSubStyle({ size: val });
              }}
            />
            <span class="standalone-slider-val">{subSize()}</span>
          </div>

          <button type="button" class="standalone-chip" onClick={handleAddExternalSub}>
            + Load external subtitle (.srt / .ass / .vtt)
          </button>
        </div>
      </Show>

      <Show when={activePopover() === "chapters"}>
        <div class="standalone-popover">
          <div class="standalone-popover-header">
            <span>Chapters</span>
            <button type="button" class="standalone-icon-btn" onClick={() => setActivePopover(null)}>
              <i class="ph ph-x" />
            </button>
          </div>
          <div class="standalone-track-list">
            <For each={chapters()}>
              {(ch) => (
                <button
                  type="button"
                  class="standalone-track-item"
                  onClick={() => {
                    engine.seek(ch.time, "absolute");
                    setActivePopover(null);
                  }}
                >
                  <span>{ch.title}</span>
                  <span style={{ opacity: 0.65 }}>{formatClock(ch.time)}</span>
                </button>
              )}
            </For>
          </div>
        </div>
      </Show>

      <Show when={activePopover() === "video"}>
        <div class="standalone-popover">
          <div class="standalone-popover-header">
            <span>Video & Audio FX</span>
            <button type="button" class="standalone-icon-btn" onClick={() => setActivePopover(null)}>
              <i class="ph ph-x" />
            </button>
          </div>
          <div class="standalone-tabs">
            <button type="button" class={`standalone-tab ${videoTab() === "picture" ? "active" : ""}`} onClick={() => setVideoTab("picture")}>Picture</button>
            <button type="button" class={`standalone-tab ${videoTab() === "transform" ? "active" : ""}`} onClick={() => setVideoTab("transform")}>Transform</button>
            <button type="button" class={`standalone-tab ${videoTab() === "eq" ? "active" : ""}`} onClick={() => setVideoTab("eq")}>Audio EQ</button>
          </div>

          <Show when={videoTab() === "picture"}>
            <div class="standalone-slider-row">
              <span>Brightness</span>
              <input type="range" min="-50" max="50" value={brightness()} onInput={(e) => applyColorAdjust({ brightness: Number(e.currentTarget.value) })} />
              <span class="standalone-slider-val">{brightness()}</span>
            </div>
            <div class="standalone-slider-row">
              <span>Contrast</span>
              <input type="range" min="-50" max="50" value={contrast()} onInput={(e) => applyColorAdjust({ contrast: Number(e.currentTarget.value) })} />
              <span class="standalone-slider-val">{contrast()}</span>
            </div>
            <div class="standalone-slider-row">
              <span>Gamma</span>
              <input type="range" min="-50" max="50" value={gamma()} onInput={(e) => applyColorAdjust({ gamma: Number(e.currentTarget.value) })} />
              <span class="standalone-slider-val">{gamma()}</span>
            </div>
            <div class="standalone-slider-row">
              <span>Saturation</span>
              <input type="range" min="-50" max="50" value={saturation()} onInput={(e) => applyColorAdjust({ saturation: Number(e.currentTarget.value) })} />
              <span class="standalone-slider-val">{saturation()}</span>
            </div>
            <div class="standalone-slider-row">
              <span>Hue</span>
              <input type="range" min="-50" max="50" value={hue()} onInput={(e) => applyColorAdjust({ hue: Number(e.currentTarget.value) })} />
              <span class="standalone-slider-val">{hue()}</span>
            </div>
            <div class="standalone-slider-row">
              <span>Sharpen</span>
              <input type="range" min="-1" max="1" step="0.05" value={sharpen()} onInput={(e) => {
                const v = Number(e.currentTarget.value); setSharpen(v); engine.setSharpen(v);
              }} />
              <span class="standalone-slider-val">{sharpen().toFixed(2)}</span>
            </div>
            <div class="standalone-slider-row">
              <span>Denoise</span>
              <input type="range" min="0" max="6" step="0.2" value={denoise()} onInput={(e) => {
                const v = Number(e.currentTarget.value); setDenoise(v); engine.setDenoise(v);
              }} />
              <span class="standalone-slider-val">{denoise().toFixed(1)}</span>
            </div>
            <div class="standalone-chip-row">
              <button
                type="button"
                class={`standalone-chip ${deinterlace() === "yes" ? "active" : ""}`}
                onClick={() => {
                  const next = deinterlace() === "yes" ? "no" : "yes";
                  setDeinterlace(next);
                  engine.setDeinterlace(next);
                }}
              >
                Deinterlace: {deinterlace().toUpperCase()}
              </button>
              <button type="button" class="standalone-chip" onClick={resetPicture}>Reset</button>
            </div>
          </Show>

          <Show when={videoTab() === "transform"}>
            <div class="standalone-section-label">Aspect Ratio</div>
            <div class="standalone-chip-row">
              <For each={ASPECTS}>
                {(a) => (
                  <button type="button" class={`standalone-chip ${aspect() === a ? "active" : ""}`} onClick={() => {
                    setAspect(a);
                    engine.setAspect(a);
                  }}>
                    {a}
                  </button>
                )}
              </For>
            </div>
            <div class="standalone-section-label">Rotate & Flip</div>
            <div class="standalone-chip-row">
              <button type="button" class="standalone-chip" onClick={() => {
                const next = (rotation() + 90) % 360;
                setRotation(next);
                engine.setRotate(next);
              }}>
                Rotate {rotation()}°
              </button>
              <button type="button" class={`standalone-chip ${hflip() ? "active" : ""}`} onClick={() => {
                const next = !hflip(); setHflip(next); engine.setFlip(next, undefined);
              }}>Flip H</button>
              <button type="button" class={`standalone-chip ${vflip() ? "active" : ""}`} onClick={() => {
                const next = !vflip(); setVflip(next); engine.setFlip(undefined, next);
              }}>Flip V</button>
            </div>
            <div class="standalone-slider-row">
              <span>Zoom</span>
              <input type="range" min="-0.5" max="2" step="0.05" value={zoom()} onInput={(e) => {
                const v = Number(e.currentTarget.value); setZoom(v); engine.setZoom(v);
              }} />
              <span class="standalone-slider-val">{zoom().toFixed(2)}</span>
            </div>
          </Show>

          <Show when={videoTab() === "eq"}>
            <div class="standalone-chip-row">
              <For each={Object.keys(EQ_PRESETS)}>
                {(name) => (
                  <button type="button" class="standalone-chip" onClick={() => {
                    const preset = EQ_PRESETS[name].slice();
                    setEqGains(preset);
                    engine.setAudioEq(preset);
                  }}>
                    {name}
                  </button>
                )}
              </For>
            </div>
            <div class="standalone-eq-grid">
              <For each={EQ_LABELS}>
                {(lbl, idx) => (
                  <div class="standalone-eq-band">
                    <input
                      type="range"
                      min="-12"
                      max="12"
                      step="1"
                      value={eqGains()[idx()]}
                      onInput={(e) => updateEqBand(idx(), Number(e.currentTarget.value))}
                    />
                    <span class="standalone-eq-label">{lbl}</span>
                  </div>
                )}
              </For>
            </div>
          </Show>
        </div>
      </Show>

      {/* Auto-hiding Floating Bottom HUD */}
      <footer class={`standalone-hud ${!controlsVisible() ? "hidden" : ""}`}>
        <div
          ref={seekRef}
          class="standalone-seek-wrap"
          onClick={handleSeekClick}
          onMouseMove={handleSeekHover}
          onMouseLeave={() => setHoverTime(null)}
        >
          <Show when={hoverTime() !== null}>
            <div class="standalone-seek-tooltip" style={{ left: `${hoverX()}px` }}>
              {formatClock(hoverTime()!)}
            </div>
          </Show>
          <div class="standalone-seek-track">
            <div class="standalone-seek-fill" style={{ width: `${progressPct()}%` }} />
            <Show when={abRangeStyle()}>
              {(style) => <div class="standalone-seek-ab" style={style()} />}
            </Show>
            <div class="standalone-seek-thumb" style={{ left: `${progressPct()}%` }} />
          </div>
        </div>

        <div class="standalone-controls-row">
          <div class="standalone-controls-group">
            <button type="button" class="standalone-icon-btn" onClick={() => engine.togglePause()} title="Play / Pause (Space)" aria-label="Play or Pause">
              <i class={paused() ? "ph-fill ph-play" : "ph-fill ph-pause"} />
            </button>
            <button type="button" class="standalone-icon-btn" onClick={() => engine.frameBackStep()} title="Previous Frame (,)" aria-label="Previous Frame">
              <i class="ph ph-skip-back" />
            </button>
            <button type="button" class="standalone-icon-btn" onClick={() => engine.frameStep()} title="Next Frame (.)" aria-label="Next Frame">
              <i class="ph ph-skip-forward" />
            </button>
            <div class="standalone-vol-wrap">
              <button
                type="button"
                class="standalone-icon-btn"
                onClick={() => engine.setMute(!muted())}
                title="Mute (M)"
                aria-label="Mute"
              >
                <i class={muted() || volume() === 0 ? "ph ph-speaker-slash" : volume() > 100 ? "ph-fill ph-speaker-high" : "ph ph-speaker-high"} />
              </button>
              <input
                type="range"
                min="0"
                max="200"
                value={muted() ? 0 : volume()}
                class={`standalone-vol-slider ${volume() > 100 && !muted() ? "boost" : ""}`}
                onInput={(e) => {
                  const val = Number(e.currentTarget.value);
                  if (muted() && val > 0) engine.setMute(false);
                  engine.setVolume(val);
                }}
                aria-label="Volume"
              />
              <span class={`standalone-vol-label ${volume() > 100 && !muted() ? "boost" : ""}`}>
                {muted() ? "0%" : `${Math.round(volume())}%`}
              </span>
            </div>
            <span class="standalone-time">
              {formatClock(timePos())} / {formatClock(duration())}
            </span>
          </div>

          <div class="standalone-controls-group">
            <button
              type="button"
              class={`standalone-pill-btn ${abLoopA() !== null ? "active" : ""}`}
              onClick={cycleAbLoop}
              title="A-B Loop"
            >
              {abLoopA() === null ? "A-B" : abLoopB() === null ? "A→?" : "A↔B"}
            </button>
            <button
              type="button"
              class={`standalone-pill-btn ${activePopover() === "speed" ? "active" : ""}`}
              onClick={() => setActivePopover(activePopover() === "speed" ? null : "speed")}
              title="Playback Speed ([ / ])"
            >
              {speed()}x
            </button>
            <Show when={chapters().length > 0}>
              <button
                type="button"
                class={`standalone-icon-btn ${activePopover() === "chapters" ? "active" : ""}`}
                onClick={() => setActivePopover(activePopover() === "chapters" ? null : "chapters")}
                title="Chapters"
                aria-label="Chapters"
              >
                <i class="ph ph-list-bullets" />
              </button>
            </Show>
            <button
              type="button"
              class={`standalone-icon-btn ${activePopover() === "tracks" ? "active" : ""}`}
              onClick={() => {
                refreshMetadata();
                setActivePopover(activePopover() === "tracks" ? null : "tracks");
              }}
              title="Audio & Subtitles (V)"
              aria-label="Audio and Subtitles"
            >
              <i class="ph ph-subtitles" />
            </button>
            <button
              type="button"
              class={`standalone-icon-btn ${activePopover() === "video" ? "active" : ""}`}
              onClick={() => setActivePopover(activePopover() === "video" ? null : "video")}
              title="Video & Equalizer"
              aria-label="Video and Equalizer"
            >
              <i class="ph ph-sliders-horizontal" />
            </button>
            <button type="button" class="standalone-icon-btn" onClick={handleScreenshot} title="Screenshot (S)" aria-label="Screenshot">
              <i class="ph ph-camera" />
            </button>
            <button type="button" class="standalone-icon-btn" onClick={handleOpenFileDialog} title="Open File" aria-label="Open File">
              <i class="ph ph-folder-open" />
            </button>
            <button type="button" class="standalone-icon-btn" onClick={toggleFullscreen} title="Fullscreen (F)" aria-label="Fullscreen">
              <i class={isFullscreen() ? "ph ph-corners-in" : "ph ph-corners-out"} />
            </button>
          </div>
        </div>
      </footer>
    </div>
  );
}
