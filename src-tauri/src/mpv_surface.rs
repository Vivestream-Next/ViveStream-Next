use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SurfaceAttachResult {
    pub attached: bool,
    pub wid: Option<i64>,
    pub surface_mode: String,
    pub note: Option<String>,
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::Mutex;

    type HWND = *mut c_void;
    type HINSTANCE = *mut c_void;
    type HBRUSH = *mut c_void;
    type LRESULT = isize;
    type WPARAM = usize;
    type LPARAM = isize;

    #[repr(C)]
    struct RECT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct WNDCLASSW {
        style: u32,
        lpfn_wnd_proc: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: HINSTANCE,
        h_icon: *mut c_void,
        h_cursor: *mut c_void,
        hbr_background: HBRUSH,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
    }

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    const WS_CLIPCHILDREN: u32 = 0x0200_0000;
    const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
    const WS_DISABLED: u32 = 0x0800_0000;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_SHOWWINDOW: u32 = 0x0040;
    const SWP_HIDEWINDOW: u32 = 0x0080;
    const SW_HIDE: i32 = 0;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const BLACK_BRUSH: i32 = 4;
    const WM_ERASEBKGND: u32 = 0x0014;

    extern "system" {
        fn GetModuleHandleW(module_name: *const u16) -> HINSTANCE;
        fn RegisterClassW(wc: *const WNDCLASSW) -> u16;
        fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
        fn GetStockObject(i: i32) -> *mut c_void;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: HWND,
            menu: *mut c_void,
            instance: HINSTANCE,
            param: *mut c_void,
        ) -> HWND;
        fn DestroyWindow(hwnd: HWND) -> i32;
        fn ShowWindow(hwnd: HWND, cmd_show: i32) -> i32;
        fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> i32;
        fn SetWindowPos(
            hwnd: HWND,
            hwnd_insert_after: HWND,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn IsIconic(hwnd: HWND) -> i32;
        fn IsWindowVisible(hwnd: HWND) -> i32;
    }

    unsafe extern "system" fn surface_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_ERASEBKGND {
            // Keep black background with zero flicker while mpv draws frames
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    static CLASS_REGISTERED: Mutex<bool> = Mutex::new(false);
    static BACKING_HWND: Mutex<Option<isize>> = Mutex::new(None);

    fn wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn ensure_class_registered() -> Result<Vec<u16>, String> {
        let class_name = wide_null("ViveStreamMpvSurface");
        let mut reg = CLASS_REGISTERED
            .lock()
            .map_err(|_| "CLASS_REGISTERED poisoned")?;
        if !*reg {
            unsafe {
                let hinst = GetModuleHandleW(ptr::null());
                let wc = WNDCLASSW {
                    style: 0,
                    lpfn_wnd_proc: surface_wnd_proc,
                    cb_cls_extra: 0,
                    cb_wnd_extra: 0,
                    h_instance: hinst,
                    h_icon: ptr::null_mut(),
                    h_cursor: ptr::null_mut(),
                    hbr_background: GetStockObject(BLACK_BRUSH),
                    lpsz_menu_name: ptr::null(),
                    lpsz_class_name: class_name.as_ptr(),
                };
                let _ = RegisterClassW(&wc);
            }
            *reg = true;
        }
        Ok(class_name)
    }

    fn main_hwnd(app: &AppHandle) -> Option<HWND> {
        app.get_webview_window("main")
            .and_then(|w| w.hwnd().ok())
            .map(|h| h.0 as HWND)
    }

    pub fn attach_surface(app: &AppHandle) -> Result<SurfaceAttachResult, String> {
        let parent = main_hwnd(app).ok_or("Main window HWND unavailable")?;
        let mut guard = BACKING_HWND.lock().map_err(|_| "BACKING_HWND poisoned")?;

        let surface_hwnd = if let Some(addr) = *guard {
            addr as HWND
        } else {
            let class_name = ensure_class_registered()?;
            let title = wide_null("ViveStream Video Surface");
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 720,
            };
            unsafe {
                let _ = GetWindowRect(parent, &mut rect);
            }
            let w = (rect.right - rect.left).max(1);
            let h = (rect.bottom - rect.top).max(1);
            let hinst = unsafe { GetModuleHandleW(ptr::null()) };
            // Create a click-through, no-activate, toolwindow backing surface placed immediately
            // behind the transparent WebView2 main window so HTML controls always stay on top.
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | WS_DISABLED,
                    rect.left,
                    rect.top,
                    w,
                    h,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    hinst,
                    ptr::null_mut(),
                )
            };
            if hwnd.is_null() {
                return Err("Failed to create Win32 backing video surface HWND".to_string());
            }
            *guard = Some(hwnd as isize);
            hwnd
        };

        drop(guard);
        sync_bounds(app);

        Ok(SurfaceAttachResult {
            attached: true,
            wid: Some(surface_hwnd as isize as i64),
            surface_mode: "windows-backing-hwnd".to_string(),
            note: Some(
                "libmpv renders to a click-through backing HWND synced directly beneath the transparent WebView2 HUD."
                    .to_string(),
            ),
        })
    }

    pub fn sync_bounds(app: &AppHandle) {
        let Some(parent) = main_hwnd(app) else {
            return;
        };
        let Ok(guard) = BACKING_HWND.lock() else {
            return;
        };
        let Some(surface_addr) = *guard else {
            return;
        };
        let surface = surface_addr as HWND;
        unsafe {
            if IsIconic(parent) != 0 || IsWindowVisible(parent) == 0 {
                ShowWindow(surface, SW_HIDE);
                return;
            }
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if GetWindowRect(parent, &mut rect) != 0 {
                let w = (rect.right - rect.left).max(1);
                let h = (rect.bottom - rect.top).max(1);
                SetWindowPos(
                    surface,
                    parent,
                    rect.left,
                    rect.top,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                ShowWindow(surface, SW_SHOWNOACTIVATE);
            }
        }
    }

    pub fn detach_surface(_app: &AppHandle) {
        if let Ok(guard) = BACKING_HWND.lock() {
            if let Some(surface_addr) = *guard {
                unsafe {
                    SetWindowPos(
                        surface_addr as HWND,
                        ptr::null_mut(),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_HIDEWINDOW,
                    );
                }
            }
        }
    }

    pub fn destroy_surface(_app: &AppHandle) {
        if let Ok(mut guard) = BACKING_HWND.lock() {
            if let Some(surface_addr) = guard.take() {
                unsafe {
                    let _ = DestroyWindow(surface_addr as HWND);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;

    pub fn attach_surface(app: &AppHandle) -> Result<SurfaceAttachResult, String> {
        let is_wayland = std::env::var("WAYLAND_DISPLAY")
            .map(|v| !v.is_empty())
            .unwrap_or(false)
            && std::env::var("GDK_BACKEND").as_deref() != Ok("x11");

        if is_wayland {
            return Ok(SurfaceAttachResult {
                attached: false,
                wid: None,
                surface_mode: "wayland-window-fallback".to_string(),
                note: Some(
                    "Native Wayland/Hyprland does not expose an X11 wid for embedding behind WebKitGTK. Launch with GDK_BACKEND=x11 for embedded layering, or VIVESTREAM_SAFE_GRAPHICS=1 if compositing flickers. Falling back to standalone mpv window / HTML5 surface."
                        .to_string(),
                ),
            });
        }

        // Under X11 / XWayland we can extract the XID from the Tauri window handle.
        if let Some(win) = app.get_webview_window("main") {
            use tauri::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(wh) = win.window_handle() {
                match wh.as_raw() {
                    RawWindowHandle::Xlib(h) => {
                        return Ok(SurfaceAttachResult {
                            attached: true,
                            wid: Some(h.window as i64),
                            surface_mode: "linux-x11-wid".to_string(),
                            note: Some(
                                "Attached to X11 window handle. If WebKitGTK occludes or flickers with your GPU driver, run with VIVESTREAM_SAFE_GRAPHICS=1."
                                    .to_string(),
                            ),
                        });
                    }
                    RawWindowHandle::Xcb(h) => {
                        return Ok(SurfaceAttachResult {
                            attached: true,
                            wid: Some(h.window.get() as i64),
                            surface_mode: "linux-xcb-wid".to_string(),
                            note: Some("Attached to XCB window handle.".to_string()),
                        });
                    }
                    _ => {}
                }
            }
        }

        Ok(SurfaceAttachResult {
            attached: false,
            wid: None,
            surface_mode: "linux-standalone-fallback".to_string(),
            note: Some(
                "Could not resolve an X11/XCB window handle; using standalone mpv output or HTML5 fallback."
                    .to_string(),
            ),
        })
    }

    pub fn sync_bounds(_app: &AppHandle) {}
    pub fn detach_surface(_app: &AppHandle) {}
    pub fn destroy_surface(_app: &AppHandle) {}
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
mod imp {
    use super::*;

    pub fn attach_surface(_app: &AppHandle) -> Result<SurfaceAttachResult, String> {
        Ok(SurfaceAttachResult {
            attached: false,
            wid: None,
            surface_mode: "unsupported-platform".to_string(),
            note: Some("ViveStream-Next targets Windows and Linux only.".to_string()),
        })
    }

    pub fn sync_bounds(_app: &AppHandle) {}
    pub fn detach_surface(_app: &AppHandle) {}
    pub fn destroy_surface(_app: &AppHandle) {}
}

pub use imp::{attach_surface, destroy_surface, detach_surface, sync_bounds};
