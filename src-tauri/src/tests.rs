#[cfg(test)]
mod tests {
    use crate::downloader::get_binary_paths;
    use crate::extract_media_arg;
    use std::path::PathBuf;

    #[test]
    fn test_get_binary_paths() {
        let bin_dir = PathBuf::from("/mock/bin/folder");
        let (ytdlp, ffmpeg, qjs) = get_binary_paths(&bin_dir);

        #[cfg(target_os = "windows")]
        {
            assert_eq!(ytdlp, bin_dir.join("yt-dlp.exe"));
            assert_eq!(ffmpeg, bin_dir.join("ffmpeg.exe"));
            assert_eq!(qjs, bin_dir.join("qjs.exe"));
        }

        #[cfg(not(target_os = "windows"))]
        {
            assert_eq!(ytdlp, bin_dir.join("yt-dlp"));
            assert_eq!(ffmpeg, bin_dir.join("ffmpeg"));
            assert_eq!(qjs, bin_dir.join("qjs"));
        }
    }

    #[test]
    fn test_extract_media_arg_cases() {
        // Normal launch with no args
        let args = vec!["vivestream-next".to_string()];
        assert_eq!(extract_media_arg(&args, None), None);

        // Flags ignored
        let args = vec!["vivestream-next".to_string(), "--verbose".to_string()];
        assert_eq!(extract_media_arg(&args, None), None);

        // Stream URLs accepted
        let args = vec![
            "vivestream-next".to_string(),
            "https://example.com/live.m3u8".to_string(),
        ];
        assert_eq!(
            extract_media_arg(&args, None),
            Some("https://example.com/live.m3u8".to_string())
        );

        let args = vec![
            "vivestream-next".to_string(),
            "rtsp://cam.local/stream1".to_string(),
        ];
        assert_eq!(
            extract_media_arg(&args, None),
            Some("rtsp://cam.local/stream1".to_string())
        );

        // Media file extensions resolved against cwd
        let args = vec!["vivestream-next".to_string(), "movie.mkv".to_string()];
        let expected = PathBuf::from("/tmp/media").join("movie.mkv");
        assert_eq!(
            extract_media_arg(&args, Some("/tmp/media")),
            Some(expected.to_string_lossy().into_owned())
        );
    }
}
