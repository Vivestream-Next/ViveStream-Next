# libmpv Setup Guide (Windows & Linux)

ViveStream-Next loads `libmpv` dynamically at runtime (via `libloading`) using the stable `libmpv` C API v2 (`mpv >= 0.35.0`). This means:

- **No compile-time headers or import libraries are required** to run `cargo check`, `cargo test`, or `bun run tauri dev`.
- If `libmpv` is not installed yet, ViveStream-Next gracefully falls back to the built-in `HTMLVideoElement` backend and surfaces a clear status message from `mpv_get_status`.
- As soon as `libmpv-2.dll` (Windows) or `libmpv.so.2` (Linux) is present, ViveStream-Next automatically enables hardware-decoded `libmpv` playback with all built-in features.

---

## Windows (MSVC / x86_64)

### Option A: 1-Click Auto-Install (Built-in)
When opening a video in Standalone Player Mode without `libmpv-2.dll`, click the **`Enable libmpv`** button next to the `HTML5` badge in the top bar. ViveStream-Next automatically downloads the latest baseline `mpv-dev-x86_64-*.7z` release from `shinchiro/mpv-winbuild-cmake` (with `zhongfly/mpv-winbuild` fallback) and extracts `libmpv-2.dll` into `%APPDATA%\com.localghost.vivestream-next\bin\libmpv-2.dll` (requires `7z.exe` / 7-Zip / NanaZip).

### Option B: Manual Install
1. Download a current `mpv-dev-x86_64-*.7z` archive (prefer the baseline non-`-v3` build for universal CPU compatibility) from:
   - `shinchiro/mpv-winbuild-cmake` releases on GitHub (recommended)
   - `zhongfly/mpv-winbuild` releases on GitHub
2. Extract **`libmpv-2.dll`** from the archive (using 7-Zip / NanaZip).
3. Place `libmpv-2.dll` in any of the locations ViveStream-Next checks (in order):
   - The directory pointed to by the `MPV_LIB_DIR` environment variable
   - Next to the compiled `vivestream-next.exe` (for portable/bundled release layouts)
   - `%APPDATA%\com.localghost.vivestream-next\bin\libmpv-2.dll` (default app bin dir)
   - `%USERPROFILE%\ViveStream\bin\libmpv-2.dll` (legacy path)
   - Any directory on system `PATH`

Quick PowerShell command (requires `7z` and `curl.exe`):
```powershell
$rel = Invoke-RestMethod "https://api.github.com/repos/shinchiro/mpv-winbuild-cmake/releases/latest"
$asset = $rel.assets | Where-Object { $_.name -match "^mpv-dev-x86_64-[^-v].*\.7z$" } | Select-Object -First 1
curl.exe -L -o "$env:TEMP\mpv-dev.7z" $asset.browser_download_url
7z e "$env:TEMP\mpv-dev.7z" -o"$env:APPDATA\com.localghost.vivestream-next\bin" "libmpv-2.dll" -y
Remove-Item "$env:TEMP\mpv-dev.7z"
```

> **Optional (if you ever switch to compile-time `libmpv2` crate bindings):**
> Keep `mpv.lib` (or `libmpv.dll.a` for MinGW) and `include/mpv/client.h` from the same `mpv-dev` archive and add the directory to `rustc-link-search`.

---

## Linux (Arch, Ubuntu/Debian, Fedora)

Install `mpv` / `libmpv` from your package manager:

- **Arch Linux / Manjaro / EndeavourOS:**
  ```bash
  sudo pacman -S mpv
  ```
- **Ubuntu / Debian (22.04+):**
  ```bash
  sudo apt install libmpv2
  # If you ever build with compile-time bindings:
  sudo apt install libmpv-dev
  ```
- **Fedora:**
  ```bash
  sudo dnf install mpv-libs
  # Optional dev headers:
  sudo dnf install mpv-libs-devel
  ```

ViveStream-Next probes `MPV_LIB_DIR`, the executable directory, `~/ViveStream/bin`, and the standard dynamic linker names (`libmpv.so.2`, `libmpv.so.1`, `libmpv.so`).

### Linux Wayland / Hyprland & WebKitGTK Notes

- ViveStream-Next keeps hardware-accelerated WebKitGTK DMA-BUF rendering enabled by default and disables the Bubblewrap sandbox (`WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1`) in `src-tauri/src/main.rs`.
- If you encounter black frames or flickering with an older NVIDIA driver or nested compositor, try:
  ```bash
  VIVESTREAM_SAFE_GRAPHICS=1 vivestream-next "movie.mkv"
  ```
- If Wayland subsurface layering misbehaves on your compositor, fall back to XWayland for the session:
  ```bash
  GDK_BACKEND=x11 vivestream-next "movie.mkv"
  ```
- For hardware decoding on Intel/AMD, ensure `mesa`, `libva-mesa-driver` (AMD), or `intel-media-driver` (Intel) is installed so `hwdec=auto-safe` activates VA-API automatically.

---

## Verifying `libmpv` Detection

In the app (or DevTools console):
```ts
await invoke("mpv_get_status");
// => { available: true, initialized: true, library_path: "...", api_version: "2.x", vo: "gpu-next", hwdec: "auto-safe", error: null }
```
