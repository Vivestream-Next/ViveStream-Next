import { invoke, convertFileSrc } from "@tauri-apps/api/core";
import { listen, UnlistenFn } from "@tauri-apps/api/event";
import {
  getSharedVideoElement,
  syncSharedVideoSource,
} from "./persistentPlayer";

export type PlaybackBackend = "mpv" | "html5";

export interface MpvStatus {
  available: boolean;
  initialized: boolean;
  library_path: string | null;
  api_version: string | null;
  vo: string | null;
  hwdec: string | null;
  wid_attached: boolean;
  error: string | null;
}

export interface SurfaceAttachResult {
  attached: boolean;
  wid: number | null;
  surface_mode: string;
  note: string | null;
}

export interface MpvTrack {
  id: number;
  type: "video" | "audio" | "sub" | string;
  title: string | null;
  lang: string | null;
  codec: string | null;
  selected: boolean;
  default: boolean;
  forced: boolean;
  external: boolean;
  channels: number | null;
  sample_rate: number | null;
  width: number | null;
  height: number | null;
  fps: number | null;
}

export interface MpvChapter {
  index: number;
  title: string;
  time: number;
}

export interface MpvMediaInfo {
  path: string | null;
  media_title: string | null;
  file_format: string | null;
  file_size: number | null;
  duration: number;
  video_codec: string | null;
  audio_codec: string | null;
  hwdec_current: string | null;
  width: number | null;
  height: number | null;
  fps: number | null;
  pixel_format: string | null;
  primaries: string | null;
  gamma: string | null;
  color_matrix: string | null;
  is_hdr: boolean;
  audio_channels: number | null;
  audio_sample_rate: number | null;
  video_bitrate: number | null;
  audio_bitrate: number | null;
}

export interface SubStyleOptions {
  size?: number;
  font?: string;
  color?: string;
  back_color?: string;
  border_size?: number;
  border_color?: string;
  pos?: number;
  bold?: boolean;
}

export interface ColorAdjustOptions {
  brightness?: number;
  contrast?: number;
  gamma?: number;
  saturation?: number;
  hue?: number;
}

export interface MpvStateEvent {
  time_pos: number;
  duration: number;
  paused: boolean;
  buffering: boolean;
  eof: boolean;
  volume: number;
  mute: boolean;
  speed: number;
  ab_loop_a: number | null;
  ab_loop_b: number | null;
  media_title: string | null;
  path: string | null;
  track_count: number;
  chapter_count: number;
  video_codec: string | null;
  audio_codec: string | null;
  width: number | null;
  height: number | null;
  reason: string;
}

export interface PlaybackStateSnapshot {
  backend: PlaybackBackend;
  timePos: number;
  duration: number;
  paused: boolean;
  buffering: boolean;
  eof: boolean;
  volume: number; // 0..200
  mute: boolean;
  speed: number; // 0.25..4.0
  abLoopA: number | null;
  abLoopB: number | null;
  mediaTitle: string | null;
  path: string | null;
  videoCodec: string | null;
  audioCodec: string | null;
  width: number | null;
  height: number | null;
  tracksDirty: boolean;
  chaptersDirty: boolean;
  error: string | null;
}

export interface LoadSourceOptions {
  videoId?: string;
  extension?: string;
  append?: boolean;
}

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && !!(window as any).__TAURI_INTERNALS__;
}

function isStreamUrl(src: string): boolean {
  return /^(https?|rtsps?|rtmps?|mmsh?|udp|rtp|file):\/\//i.test(src);
}

export function resolveHtml5Src(source: string, opts?: LoadSourceOptions): string {
  if (opts?.videoId) {
    return `http://127.0.0.1:1422/Videos/${opts.videoId}.${opts.extension || "mp4"}`;
  }
  if (isStreamUrl(source)) {
    return source;
  }
  if (isTauriRuntime()) {
    try {
      return convertFileSrc(source);
    } catch {
      return source;
    }
  }
  return source;
}

export class PlaybackEngine {
  private backend: PlaybackBackend = "html5";
  private mpvStatus: MpvStatus | null = null;
  private surfaceResult: SurfaceAttachResult | null = null;
  private subscribers = new Set<(state: PlaybackStateSnapshot) => void>();
  private unlistenMpv: UnlistenFn | null = null;
  private htmlVideo: HTMLVideoElement | null = null;
  private htmlCleanups: Array<() => void> = [];
  private state: PlaybackStateSnapshot = {
    backend: "html5",
    timePos: 0,
    duration: 0,
    paused: true,
    buffering: false,
    eof: false,
    volume: 100,
    mute: false,
    speed: 1,
    abLoopA: null,
    abLoopB: null,
    mediaTitle: null,
    path: null,
    videoCodec: null,
    audioCodec: null,
    width: null,
    height: null,
    tracksDirty: false,
    chaptersDirty: false,
    error: null,
  };

  getBackend(): PlaybackBackend {
    return this.backend;
  }

  getMpvStatus(): MpvStatus | null {
    return this.mpvStatus;
  }

  getSurfaceResult(): SurfaceAttachResult | null {
    return this.surfaceResult;
  }

  getState(): PlaybackStateSnapshot {
    return { ...this.state };
  }

  subscribe(cb: (state: PlaybackStateSnapshot) => void): () => void {
    this.subscribers.add(cb);
    cb(this.getState());
    return () => {
      this.subscribers.delete(cb);
    };
  }

  private emit() {
    const snap = this.getState();
    this.subscribers.forEach((cb) => cb(snap));
  }

  async probeMpvStatus(): Promise<MpvStatus> {
    if (!isTauriRuntime()) {
      const status: MpvStatus = {
        available: false,
        initialized: false,
        library_path: null,
        api_version: null,
        vo: null,
        hwdec: null,
        wid_attached: false,
        error: "Tauri runtime unavailable",
      };
      this.mpvStatus = status;
      return status;
    }
    try {
      const status = await invoke<MpvStatus>("mpv_get_status");
      this.mpvStatus = status;
      return status;
    } catch (err) {
      const status: MpvStatus = {
        available: false,
        initialized: false,
        library_path: null,
        api_version: null,
        vo: null,
        hwdec: null,
        wid_attached: false,
        error: String(err),
      };
      this.mpvStatus = status;
      return status;
    }
  }

  async init(options?: {
    preferMpv?: boolean;
    attachNativeSurface?: boolean;
    htmlVideoEl?: HTMLVideoElement;
  }): Promise<{ backend: PlaybackBackend; surface: SurfaceAttachResult | null; status: MpvStatus }> {
    const preferMpv = options?.preferMpv ?? true;
    const status = await this.probeMpvStatus();

    if (preferMpv && status.available && isTauriRuntime()) {
      try {
        let surface: SurfaceAttachResult | null = null;
        if (options?.attachNativeSurface) {
          surface = await invoke<SurfaceAttachResult>("mpv_attach_main_surface");
          this.surfaceResult = surface;
        }
        await invoke<MpvStatus>("mpv_ensure_initialized");
        this.backend = "mpv";
        this.state.backend = "mpv";
        await this.setupMpvEventListener();
        this.emit();
        return { backend: "mpv", surface, status: await this.probeMpvStatus() };
      } catch (err) {
        this.mpvStatus = {
          ...status,
          initialized: false,
          error: String(err),
        };
      }
    }

    this.backend = "html5";
    this.state.backend = "html5";
    this.bindHtmlVideo(options?.htmlVideoEl);
    this.emit();
    return { backend: "html5", surface: this.surfaceResult, status: this.mpvStatus || status };
  }

  private async setupMpvEventListener() {
    if (this.unlistenMpv) return;
    this.unlistenMpv = await listen<MpvStateEvent>("mpv-state", (event) => {
      const p = event.payload;
      if (!p) return;
      this.state = {
        ...this.state,
        backend: "mpv",
        timePos: p.time_pos ?? this.state.timePos,
        duration: p.duration ?? this.state.duration,
        paused: p.paused ?? this.state.paused,
        buffering: p.buffering ?? this.state.buffering,
        eof: p.eof ?? this.state.eof,
        volume: p.volume ?? this.state.volume,
        mute: p.mute ?? this.state.mute,
        speed: p.speed ?? this.state.speed,
        abLoopA: p.ab_loop_a ?? this.state.abLoopA,
        abLoopB: p.ab_loop_b ?? this.state.abLoopB,
        mediaTitle: p.media_title ?? this.state.mediaTitle,
        path: p.path ?? this.state.path,
        videoCodec: p.video_codec ?? this.state.videoCodec,
        audioCodec: p.audio_codec ?? this.state.audioCodec,
        width: p.width ?? this.state.width,
        height: p.height ?? this.state.height,
        tracksDirty: p.reason === "tracks" || p.reason === "file-loaded",
        chaptersDirty: p.reason === "chapters" || p.reason === "file-loaded",
      };
      this.emit();
    });
  }

  bindHtmlVideo(el?: HTMLVideoElement) {
    this.unbindHtmlVideo();
    const video = el || getSharedVideoElement();
    if (!video) return;
    this.htmlVideo = video;

    const add = (evt: string, fn: () => void) => {
      video.addEventListener(evt, fn);
      this.htmlCleanups.push(() => video.removeEventListener(evt, fn));
    };

    add("timeupdate", () => {
      this.state.timePos = video.currentTime || 0;
      this.emit();
    });
    add("loadedmetadata", () => {
      this.state.duration = Number.isFinite(video.duration) ? video.duration : 0;
      this.state.width = video.videoWidth || null;
      this.state.height = video.videoHeight || null;
      this.emit();
    });
    add("play", () => {
      this.state.paused = false;
      this.state.eof = false;
      this.emit();
    });
    add("pause", () => {
      this.state.paused = true;
      this.emit();
    });
    add("waiting", () => {
      this.state.buffering = true;
      this.emit();
    });
    add("canplay", () => {
      this.state.buffering = false;
      this.emit();
    });
    add("loadeddata", () => {
      this.state.buffering = false;
      this.state.error = null;
      this.emit();
    });
    add("playing", () => {
      this.state.buffering = false;
      this.state.error = null;
      this.emit();
    });
    add("error", () => {
      const code = video.error?.code;
      const reason =
        code === 4
          ? "Media format or source not supported by HTML5 player. Install libmpv for full codec/container support."
          : code === 3
            ? "Video decoding error. Install libmpv for hardware/FFmpeg decoding."
            : code === 2
              ? "Network error while loading media."
              : "Playback error while loading media file.";
      this.state.buffering = false;
      this.state.paused = true;
      this.state.error = video.error?.message ? `${reason} (${video.error.message})` : reason;
      this.emit();
    });
    add("ended", () => {
      this.state.eof = true;
      this.state.paused = true;
      this.emit();
    });
    add("volumechange", () => {
      this.state.volume = Math.round((video.volume ?? 1) * 100);
      this.state.mute = video.muted;
      this.emit();
    });
    add("ratechange", () => {
      this.state.speed = video.playbackRate || 1;
      this.emit();
    });
  }

  private unbindHtmlVideo() {
    this.htmlCleanups.forEach((fn) => fn());
    this.htmlCleanups = [];
  }

  async detachSurface(): Promise<void> {
    if (isTauriRuntime() && this.surfaceResult?.attached) {
      await invoke("mpv_detach_main_surface").catch(() => {});
      this.surfaceResult = null;
    }
  }

  async dispose(): Promise<void> {
    this.unlistenMpv?.();
    this.unlistenMpv = null;
    this.unbindHtmlVideo();
    await this.detachSurface();
    this.subscribers.clear();
  }

  async loadSource(source: string, opts?: LoadSourceOptions): Promise<void> {
    this.state.path = source;
    this.state.eof = false;
    this.state.error = null;
    this.state.buffering = true;
    this.state.mediaTitle = source.split(/[\\/]/).pop() || source;
    if (this.backend === "mpv") {
      try {
        await invoke("mpv_load_file", {
          path: source,
          append: opts?.append ?? false,
        });
      } catch (err) {
        this.state.buffering = false;
        this.state.error = String(err);
      }
      this.emit();
      return;
    }
    if (opts?.videoId) {
      const v = syncSharedVideoSource(opts.videoId, opts.extension || "mp4");
      this.bindHtmlVideo(v);
      await v.play().catch(() => {});
      this.emit();
      return;
    }
    const video = this.htmlVideo || getSharedVideoElement();
    if (video) {
      let resolvedSrc = resolveHtml5Src(source, opts);
      // Use the token-gated loopback HTTP byte-range server for local files so
      // files outside Tauri's assetProtocol.scope (e.g. Downloads, Desktop) play & seek reliably.
      if (isTauriRuntime() && !isStreamUrl(source) && !source.startsWith("blob:")) {
        try {
          resolvedSrc = await invoke<string>("register_standalone_media_url", {
            path: source,
          });
        } catch (err) {
          this.state.buffering = false;
          this.state.error = `Could not open local file: ${String(err)}`;
          this.emit();
          return;
        }
      }
      video.src = resolvedSrc;
      video.load();
      video.play().catch(() => {
        // Autoplay might be paused waiting for user gesture; do not hang in buffering state
        this.state.buffering = false;
        this.emit();
      });
    } else {
      this.state.buffering = false;
    }
    this.emit();
  }

  async play(): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_play");
    } else {
      await this.htmlVideo?.play().catch(() => {});
    }
  }

  async pause(): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_pause");
    } else {
      this.htmlVideo?.pause();
    }
  }

  async togglePause(): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_toggle_pause");
    } else if (this.htmlVideo) {
      if (this.htmlVideo.paused) {
        await this.htmlVideo.play().catch(() => {});
      } else {
        this.htmlVideo.pause();
      }
    }
  }

  async stop(): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_stop");
    } else if (this.htmlVideo) {
      this.htmlVideo.pause();
      this.htmlVideo.currentTime = 0;
    }
  }

  async seek(position: number, mode: "absolute" | "relative" = "absolute"): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_seek", { position, mode });
    } else if (this.htmlVideo) {
      const target = mode === "relative" ? this.htmlVideo.currentTime + position : position;
      const max = Number.isFinite(this.htmlVideo.duration) ? this.htmlVideo.duration : Infinity;
      this.htmlVideo.currentTime = Math.max(0, Math.min(max, target));
    }
  }

  async frameStep(): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_frame_step");
    } else if (this.htmlVideo) {
      this.htmlVideo.pause();
      this.htmlVideo.currentTime = Math.min(
        this.htmlVideo.duration || Infinity,
        this.htmlVideo.currentTime + 1 / 30,
      );
    }
  }

  async frameBackStep(): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_frame_back_step");
    } else if (this.htmlVideo) {
      this.htmlVideo.pause();
      this.htmlVideo.currentTime = Math.max(0, this.htmlVideo.currentTime - 1 / 30);
    }
  }

  async setVolume(volume: number): Promise<void> {
    const clamped = Math.max(0, Math.min(200, volume));
    this.state.volume = clamped;
    if (this.backend === "mpv") {
      await invoke("mpv_set_volume", { volume: clamped });
    } else if (this.htmlVideo) {
      this.htmlVideo.volume = Math.min(1, clamped / 100);
    }
    this.emit();
  }

  async setMute(mute: boolean): Promise<void> {
    this.state.mute = mute;
    if (this.backend === "mpv") {
      await invoke("mpv_set_mute", { mute });
    } else if (this.htmlVideo) {
      this.htmlVideo.muted = mute;
    }
    this.emit();
  }

  async setRate(speed: number): Promise<void> {
    const clamped = Math.max(0.25, Math.min(4.0, speed));
    this.state.speed = clamped;
    if (this.backend === "mpv") {
      await invoke("mpv_set_speed", { speed: clamped });
    } else if (this.htmlVideo) {
      this.htmlVideo.playbackRate = clamped;
    }
    this.emit();
  }

  async setLoopFile(loopFile: "inf" | "no" | number): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_loop_file", { loopFile: String(loopFile) });
    } else if (this.htmlVideo) {
      this.htmlVideo.loop = loopFile === "inf";
    }
  }

  async setAbLoop(action: "a" | "b" | "clear", value?: number): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_ab_loop", { action, value: value ?? null });
    }
    if (action === "a") {
      this.state.abLoopA = value ?? this.state.timePos;
    } else if (action === "b") {
      this.state.abLoopB = value ?? this.state.timePos;
    } else {
      this.state.abLoopA = null;
      this.state.abLoopB = null;
    }
    this.emit();
  }

  async setAudioTrack(trackId: string): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_audio_track", { trackId });
    }
  }

  async setAudioDelay(delaySeconds: number): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_audio_delay", { delaySeconds });
    }
  }

  async setAudioEq(gainsDb: number[]): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_audio_eq", { gainsDb });
    }
  }

  async toggleAudioNormalize(enabled?: boolean): Promise<boolean> {
    if (this.backend === "mpv") {
      return await invoke<boolean>("mpv_toggle_audio_normalize", {
        enabled: enabled ?? null,
      });
    }
    return false;
  }

  async setSubTrack(trackId: string): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_sub_track", { trackId });
    }
  }

  async setSecondarySubTrack(trackId: string): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_secondary_sub_track", { trackId });
    }
  }

  async addExternalSub(path: string, select = true): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_add_external_sub", { path, select });
    }
  }

  async setSubDelay(delaySeconds: number): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_sub_delay", { delaySeconds });
    }
  }

  async setSubStyle(style: SubStyleOptions): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_sub_style", { style });
    }
  }

  async setSubVisibility(visible: boolean): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_sub_visibility", { visible });
    }
  }

  async setAspect(aspect: string): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_aspect", { aspect });
    }
  }

  async setRotate(degrees: number): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_rotate", { degrees });
    }
  }

  async setFlip(horizontal?: boolean, vertical?: boolean): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_flip", {
        horizontal: horizontal ?? null,
        vertical: vertical ?? null,
      });
    }
  }

  async setZoom(zoom: number): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_zoom", { zoom });
    }
  }

  async setPan(x: number, y: number): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_pan", { x, y });
    }
  }

  async setDeinterlace(mode: "auto" | "yes" | "no"): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_deinterlace", { mode });
    }
  }

  async setColorAdjust(options: ColorAdjustOptions): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_color_adjust", { options });
    }
  }

  async setSharpen(amount: number): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_sharpen", { amount });
    }
  }

  async setDenoise(strength: number): Promise<void> {
    if (this.backend === "mpv") {
      await invoke("mpv_set_denoise", { strength });
    }
  }

  async screenshot(path?: string, mode = "subtitles"): Promise<string | null> {
    if (this.backend === "mpv") {
      return await invoke<string>("mpv_screenshot", {
        path: path ?? null,
        mode,
      });
    }
    if (!this.htmlVideo) return null;
    try {
      const canvas = document.createElement("canvas");
      canvas.width = this.htmlVideo.videoWidth || 1280;
      canvas.height = this.htmlVideo.videoHeight || 720;
      const ctx = canvas.getContext("2d");
      if (!ctx) return null;
      ctx.drawImage(this.htmlVideo, 0, 0, canvas.width, canvas.height);
      const a = document.createElement("a");
      a.download = `vivestream_screenshot_${Date.now()}.png`;
      a.href = canvas.toDataURL("image/png");
      a.click();
      return a.download;
    } catch {
      return null;
    }
  }

  async getTracks(): Promise<MpvTrack[]> {
    if (this.backend === "mpv") {
      return await invoke<MpvTrack[]>("mpv_get_tracks");
    }
    return [];
  }

  async getChapters(): Promise<MpvChapter[]> {
    if (this.backend === "mpv") {
      return await invoke<MpvChapter[]>("mpv_get_chapters");
    }
    return [];
  }

  async getMediaInfo(): Promise<MpvMediaInfo | null> {
    if (this.backend === "mpv") {
      return await invoke<MpvMediaInfo>("mpv_get_media_info");
    }
    return null;
  }
}

export function createPlaybackEngine(): PlaybackEngine {
  return new PlaybackEngine();
}
