mod db;
mod downloader;
mod media_controls;
mod models;
mod mpv_engine;
mod mpv_surface;
mod server;
mod standalone_stream;
mod system;
mod whisper;
mod license;
mod telemetry;

#[cfg(test)]
mod tests; // Added tests module

use db::*;
use downloader::*;
use media_controls::*;
use mpv_engine::*;
use standalone_stream::*;
use license::*;
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, PlatformConfig};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use system::*;
use whisper::*;
use telemetry::*;
use tauri::{
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager,
};

pub struct StartupLaunchState {
    pub initial_media: Mutex<Option<String>>,
    pub hub_initialized: AtomicBool,
}

const MEDIA_EXTENSIONS: &[&str] = &[
    // Video
    "mp4", "mkv", "webm", "avi", "mov", "m4v", "wmv", "flv", "ts", "m2ts", "mpg", "mpeg", "ogv",
    "3gp", "3g2", "vob", "asf", "mts", "divx",
    // Audio
    "mp3", "flac", "m4a", "aac", "opus", "ogg", "wav", "wma", "mka", "alac", "ape", "wv", "ac3",
    "eac3", "dts", "oga",
    // Playlists
    "m3u", "m3u8", "pls", "xspf",
];

fn is_stream_url(arg: &str) -> bool {
    let lower = arg.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("rtsps://")
        || lower.starts_with("rtmp://")
        || lower.starts_with("rtmps://")
        || lower.starts_with("mms://")
        || lower.starts_with("mmsh://")
        || lower.starts_with("udp://")
        || lower.starts_with("rtp://")
        || lower.starts_with("file://")
}

fn has_media_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| MEDIA_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Extract a media file path or stream URL from CLI arguments (skipping argv[0] and flags).
pub fn extract_media_arg(args: &[String], cwd: Option<&str>) -> Option<String> {
    for raw in args.iter().skip(1) {
        let arg = raw.trim().trim_matches('"');
        if arg.is_empty() || arg.starts_with('-') {
            continue;
        }
        if is_stream_url(arg) {
            return Some(arg.to_string());
        }
        let candidate = PathBuf::from(arg);
        let resolved = if candidate.is_relative() {
            if let Some(dir) = cwd.filter(|d| !d.is_empty()) {
                PathBuf::from(dir).join(&candidate)
            } else {
                candidate
            }
        } else {
            candidate
        };
        if resolved.is_file() || has_media_extension(&resolved) {
            return Some(resolved.to_string_lossy().into_owned());
        }
    }
    None
}

fn run_hub_initialization(app_handle: &tauri::AppHandle) {
    if let Err(e) = init_db(app_handle) {
        eprintln!("Database initialization error: {}", e);
    }

    // Auto-migrate legacy data from %USERPROFILE%\Videos\ViveStream to %USERPROFILE%\ViveStream
    crate::system::auto_migrate_legacy_data(app_handle);

    // Asynchronously optimize thumbnails in background for smooth 60+ FPS performance
    optimize_all_thumbnails(app_handle, None, false);

    let server_handle = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        if let Ok(base_dir) = crate::system::get_base_dir(&server_handle) {
            crate::server::start_server(base_dir, server_handle).await;
        }
    });

    // Pre-warm Whisper AI engine hardware telemetry in background so AI / Lyrics Studio tabs open with 0ms latency
    let whisper_handle = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        let _ = crate::whisper::check_whisper_status(whisper_handle, Some(false)).await;
    });
}

#[tauri::command]
fn get_startup_media(state: tauri::State<'_, StartupLaunchState>) -> Option<String> {
    state.initial_media.lock().ok().and_then(|g| g.clone())
}

#[tauri::command]
fn clear_startup_media(state: tauri::State<'_, StartupLaunchState>) {
    if let Ok(mut guard) = state.initial_media.lock() {
        *guard = None;
    }
}

#[tauri::command]
fn ensure_hub_initialized(
    app: tauri::AppHandle,
    state: tauri::State<'_, StartupLaunchState>,
) -> bool {
    if state
        .hub_initialized
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        run_hub_initialization(&app);
        true
    } else {
        false
    }
}

#[cfg(target_os = "linux")]
fn suppress_ayatana_warnings() {
    unsafe {
        extern "C" fn dummy_log_handler(
            _log_domain: *const std::os::raw::c_char,
            _log_level: i32,
            _message: *const std::os::raw::c_char,
            _user_data: *mut std::ffi::c_void,
        ) {
        }

        extern "C" {
            fn g_log_set_handler(
                log_domain: *const std::os::raw::c_char,
                log_levels: i32,
                log_func: Option<
                    unsafe extern "C" fn(
                        *const std::os::raw::c_char,
                        i32,
                        *const std::os::raw::c_char,
                        *mut std::ffi::c_void,
                    ),
                >,
                user_data: *mut std::ffi::c_void,
            ) -> u32;
        }

        if let Ok(domain) = std::ffi::CString::new("libayatana-appindicator") {
            g_log_set_handler(
                domain.as_ptr(),
                0xFF,
                Some(dummy_log_handler),
                std::ptr::null_mut(),
            );
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    run_with_initial_media(None);
}

pub fn run_with_initial_media(initial_media: Option<String>) {
    #[cfg(target_os = "linux")]
    suppress_ayatana_warnings();

    let launched_standalone = initial_media.is_some();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            let cwd_opt = if cwd.is_empty() {
                None
            } else {
                Some(cwd.as_str())
            };
            if let Some(media) = extract_media_arg(&argv, cwd_opt) {
                if let Some(state) = app.try_state::<StartupLaunchState>() {
                    if let Ok(mut guard) = state.initial_media.lock() {
                        *guard = Some(media.clone());
                    }
                }
                let _ = app.emit("open-external-media", media);
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .manage(StartupLaunchState {
            initial_media: Mutex::new(initial_media),
            hub_initialized: AtomicBool::new(false),
        })
        .manage(MpvState::default())
        .manage(StandaloneStreamState::default())
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::Moved(_)
            | tauri::WindowEvent::Resized(_)
            | tauri::WindowEvent::ScaleFactorChanged { .. }
            | tauri::WindowEvent::Focused(true) => {
                crate::mpv_engine::sync_mpv_surface_bounds(window.app_handle());
            }
            tauri::WindowEvent::Destroyed | tauri::WindowEvent::CloseRequested { .. } => {
                crate::mpv_engine::destroy_mpv_surface(window.app_handle());
            }
            _ => {}
        })
        .setup(move |app| {
            let app_handle = app.handle().clone();

            // Defer heavy Hub startup when launched directly into Standalone Player Mode
            if !launched_standalone {
                if let Some(state) = app.try_state::<StartupLaunchState>() {
                    state.hub_initialized.store(true, Ordering::SeqCst);
                }
                run_hub_initialization(&app_handle);
            }

            if let Some(icon) = app.default_window_icon() {
                let handle = app.handle().clone();
                let _ = TrayIconBuilder::new()
                    .icon(icon.clone())
                    .tooltip("ViveStream")
                    .on_tray_icon_event(move |tray, event| {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = event
                        {
                            if let Some(window) = tray.app_handle().get_webview_window("main") {
                                let _ = window.show();
                                let _ = window.set_focus();
                            }
                        }
                    })
                    .build(&handle);
            }

            #[cfg(target_os = "windows")]
            let hwnd = app
                .get_webview_window("main")
                .and_then(|w| w.hwnd().ok())
                .map(|h| h.0 as *mut std::ffi::c_void);
            #[cfg(not(target_os = "windows"))]
            let hwnd = None;

            let config = PlatformConfig {
                dbus_name: "vivestream_next",
                display_name: "ViveStream",
                hwnd,
            };

            if let Ok(mut controls) = MediaControls::new(config) {
                let emit_handle = app.handle().clone();
                let _ = controls
                    .attach(move |event| match event {
                        MediaControlEvent::Play => {
                            let _ = emit_handle.emit("media-play", ());
                        }
                        MediaControlEvent::Pause => {
                            let _ = emit_handle.emit("media-pause", ());
                        }
                        MediaControlEvent::Next => {
                            let _ = emit_handle.emit("media-next", ());
                        }
                        MediaControlEvent::Previous => {
                            let _ = emit_handle.emit("media-prev", ());
                        }
                        _ => {}
                    });

                let _ = controls.set_metadata(MediaMetadata {
                    title: Some("ViveStream Idle"),
                    ..Default::default()
                });
                app.manage(Mutex::new(controls));
            }
            Ok(())
        })
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            check_binaries,
            download_binaries,
            update_binaries,
            check_engine_updates,
            get_engine_versions,
            check_app_updates,
            install_app_update,
            restart_app,
            get_video_metadata,
            download_video,
            get_downloaded_videos,
            check_favorite,
            toggle_favorite,
            get_favorites,
            get_artists,
            get_videos_by_artist,
            create_playlist,
            get_or_create_playlist,
            get_playlists,
            delete_playlist,
            add_video_to_playlist,
            remove_video_from_playlist,
            get_playlist_videos,
            wipe_dependencies,
            clean_database_and_media,
            nuclear_wipe,
            reindex_library,
            update_media_metadata,
            update_playback_status,
            update_video_added_at,
            update_video_details,
            update_playlist_title,
            update_playlist_order,
            upload_artist_avatar,
            upload_playlist_cover,
            upload_playlist_banner,
            delete_video,
            get_download_history,
            clear_download_history_db,
            delete_download_history_item,
            sync_thumbnail_cache,
            get_clipboard_text,
            set_clipboard_text,
            extract_video_dominant_colors,
            update_app_icon,
            test_fetch_po_token,
            get_po_token_status,
            set_manual_po_token,
            clear_po_token,
            refresh_po_token,
            open_companion_extension_folder,
            auto_install_companion_extension,
            launch_browser_companion_extension,
            check_whisper_status,
            install_whisper_binary,
            download_whisper_model,
            delete_whisper_model,
            generate_track_lyrics,
            get_track_lyrics,
            adjust_lyrics_offset,
            save_custom_lyrics,
            delete_track_lyrics,
            generate_batch_lyrics,
            get_cached_lyrics,
            open_whisper_folder,
            list_cached_lyrics_files,
            test_hardware_transcoding,
            get_license_status,
            activate_lemon_license,
            validate_lemon_license,
            deactivate_lemon_license,
            get_lemon_checkout_url,
            set_lemon_checkout_url,
            get_lemon_portal_url,
            get_system_telemetry,
            get_live_hardware_usage,
            run_whisper_benchmark,
            probe_media_file,
            get_whisper_capabilities,
            get_startup_media,
            clear_startup_media,
            ensure_hub_initialized,
            mpv_get_status,
            mpv_ensure_initialized,
            mpv_load_file,
            mpv_play,
            mpv_pause,
            mpv_toggle_pause,
            mpv_stop,
            mpv_seek,
            mpv_frame_step,
            mpv_frame_back_step,
            mpv_set_volume,
            mpv_set_mute,
            mpv_set_audio_track,
            mpv_set_audio_delay,
            mpv_set_audio_eq,
            mpv_toggle_audio_normalize,
            mpv_set_speed,
            mpv_set_ab_loop,
            mpv_set_loop_file,
            mpv_set_sub_track,
            mpv_set_secondary_sub_track,
            mpv_add_external_sub,
            mpv_set_sub_delay,
            mpv_set_sub_style,
            mpv_set_sub_visibility,
            mpv_set_aspect,
            mpv_set_rotate,
            mpv_set_flip,
            mpv_set_zoom,
            mpv_set_pan,
            mpv_set_deinterlace,
            mpv_set_color_adjust,
            mpv_set_sharpen,
            mpv_set_denoise,
            mpv_screenshot,
            mpv_get_tracks,
            mpv_get_chapters,
            mpv_get_media_info,
            mpv_set_wid,
            mpv_attach_main_surface,
            mpv_detach_main_surface,
            mpv_sync_surface_bounds,
            mpv_install_binary,
            mpv_write_test_status,
            register_standalone_media_url
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

pub fn run_pot_test(video_id: Option<String>) {
    #[cfg(target_os = "linux")]
    suppress_ayatana_warnings();

    let target_id = video_id.unwrap_or_else(|| "dQw4w9WgXcQ".to_string());

    println!("\n============================================================");
    println!("  ViveStream-Next: PO Token Extraction Live Test");
    println!(
        "  Target Video: https://www.youtube.com/watch?v={}",
        target_id
    );
    println!("============================================================\n");

    tauri::Builder::default()
        .setup(move |app| {
            let handle = app.handle().clone();
            let vid = target_id.clone();

            if let Some(main_win) = app.get_webview_window("main") {
                let _ = main_win.hide();
            }

            tauri::async_runtime::spawn(async move {
                println!("[TEST] Initializing native OS WebView and BotGuard interceptor...");
                let start = std::time::Instant::now();
                match crate::downloader::extract_po_token(&handle, &vid).await {
                    Ok(token) => {
                        println!("\n============================================================");
                        println!(
                            "  [SUCCESS] PO TOKEN ACQUIRED in {:.2}s!",
                            start.elapsed().as_secs_f64()
                        );
                        println!("  Token length: {} chars", token.len());
                        println!("  Token value: {}", token);
                        println!("============================================================\n");
                        crate::downloader::save_po_token_to_disk(&handle, &token);
                        std::process::exit(0);
                    }
                    Err(e) => {
                        println!("\n============================================================");
                        println!("  [TEST RESULT] PO TOKEN EXTRACTION: {}", e);
                        println!("  Elapsed time: {:.2}s", start.elapsed().as_secs_f64());
                        println!("============================================================\n");
                        std::process::exit(1);
                    }
                }
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running PO token test");
}
