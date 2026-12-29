//! Media classification by extension. No container parsing: duration/
//! codec metadata would need a demuxer dependency, which is out of
//! scope for the lightweight engine; size/mtime/mime are real.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Audio,
    Video,
}

impl MediaKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            MediaKind::Audio => "audio",
            MediaKind::Video => "video",
        }
    }
}

const AUDIO_EXTS: [&str; 9] = ["mp3", "m4a", "aac", "ogg", "oga", "opus", "wav", "flac", "wma"];
const VIDEO_EXTS: [&str; 9] = ["mp4", "m4v", "webm", "mkv", "mov", "avi", "mpg", "mpeg", "3gp"];

pub fn classify(name: &str) -> Option<MediaKind> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    if AUDIO_EXTS.contains(&ext.as_str()) {
        Some(MediaKind::Audio)
    } else if VIDEO_EXTS.contains(&ext.as_str()) {
        Some(MediaKind::Video)
    } else {
        None
    }
}

/// Classify from a provider MIME type (SAF entries), falling back to the
/// file name when the provider reports a generic type.
pub fn classify_mime_or_name(mime: &str, name: &str) -> Option<MediaKind> {
    if mime.starts_with("audio/") {
        Some(MediaKind::Audio)
    } else if mime.starts_with("video/") {
        Some(MediaKind::Video)
    } else {
        classify(name)
    }
}

pub fn mime_for_media(name: &str) -> &'static str {
    crate::websites::mime::mime_for_site_file(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification() {
        assert_eq!(classify("song.MP3"), Some(MediaKind::Audio));
        assert_eq!(classify("a.flac"), Some(MediaKind::Audio));
        assert_eq!(classify("movie.mkv"), Some(MediaKind::Video));
        assert_eq!(classify("clip.webm"), Some(MediaKind::Video));
        assert_eq!(classify("photo.jpg"), None);
        assert_eq!(classify("noext"), None);
        assert_eq!(classify_mime_or_name("audio/mpeg", "x.bin"), Some(MediaKind::Audio));
        assert_eq!(
            classify_mime_or_name("application/octet-stream", "x.mp4"),
            Some(MediaKind::Video)
        );
        assert_eq!(mime_for_media("a.mp3"), "audio/mpeg");
        assert_eq!(mime_for_media("a.mkv"), "video/x-matroska");
    }
}
