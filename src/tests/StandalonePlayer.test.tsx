import { render, screen, fireEvent, waitFor } from "@solidjs/testing-library";
import { describe, it, expect, vi, beforeEach } from "vitest";
import StandalonePlayer from "../pages/StandalonePlayer";

const mockNavigate = vi.fn();

vi.mock("@solidjs/router", () => ({
  useNavigate: () => mockNavigate,
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn((cmd: string) => {
    if (cmd === "get_startup_media") {
      return Promise.resolve("C:/Movies/sample.mkv");
    }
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

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    minimize: vi.fn(),
    toggleMaximize: vi.fn(),
    close: vi.fn(),
    setFullscreen: vi.fn(() => Promise.resolve()),
    setAlwaysOnTop: vi.fn(() => Promise.resolve()),
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(() => Promise.resolve(null)),
}));

beforeAll(() => {
  HTMLVideoElement.prototype.play = vi.fn().mockResolvedValue(undefined);
  HTMLVideoElement.prototype.pause = vi.fn();
  HTMLVideoElement.prototype.load = vi.fn();
});

describe("StandalonePlayer", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("renders minimal HUD, loads startup media, and switches back to Hub", async () => {
    render(() => <StandalonePlayer />);

    await waitFor(() => {
      expect(screen.getByText("sample.mkv")).toBeInTheDocument();
    });

    expect(screen.getByText("Back to Hub")).toBeInTheDocument();
    expect(screen.getByText("A-B")).toBeInTheDocument();

    // Open speed popover
    fireEvent.click(screen.getByTitle(/Playback Speed/i));
    expect(screen.getByText(/Playback Speed \(pitch preserved\)/i)).toBeInTheDocument();

    // Click Back to Hub
    fireEvent.click(screen.getByText("Back to Hub"));
    await waitFor(() => {
      expect(mockNavigate).toHaveBeenCalledWith("/", { replace: true });
    });
  });

  it("opens Audio & Subtitles and Video/EQ popovers", async () => {
    render(() => <StandalonePlayer />);

    fireEvent.click(screen.getByLabelText("Audio and Subtitles"));
    expect(screen.getByText("Audio Normalization: OFF")).toBeInTheDocument();
    expect(screen.getByText(/Load external subtitle/i)).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Video and Equalizer"));
    expect(screen.getByText("Brightness")).toBeInTheDocument();

    fireEvent.click(screen.getByText("Audio EQ"));
    expect(screen.getByText("Bass Boost")).toBeInTheDocument();
    expect(screen.getByText("Cinema")).toBeInTheDocument();
  });
});
