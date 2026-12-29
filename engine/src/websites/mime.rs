//! MIME types for hosted static sites. Extends the file-server table
//! (files::mime_for_name) with web-asset types it did not need.

pub fn mime_for_site_file(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext.to_ascii_lowercase().as_str() {
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "eot" => "application/vnd.ms-fontobject",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "xml" => "application/xml",
        "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "opus" => "audio/opus",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        _ => crate::files::mime_for_name(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_mime_table() {
        for (name, mime) in [
            ("index.html", "text/html; charset=utf-8"),
            ("a.css", "text/css; charset=utf-8"),
            ("a.js", "text/javascript; charset=utf-8"),
            ("a.mjs", "text/javascript; charset=utf-8"),
            ("a.json", "application/json"),
            ("a.png", "image/png"),
            ("a.jpg", "image/jpeg"),
            ("a.gif", "image/gif"),
            ("a.svg", "image/svg+xml"),
            ("a.webp", "image/webp"),
            ("favicon.ico", "image/x-icon"),
            ("a.woff", "font/woff"),
            ("a.woff2", "font/woff2"),
            ("a.ttf", "font/ttf"),
            ("a.wasm", "application/wasm"),
            ("a.mp4", "video/mp4"),
            ("a.mp3", "audio/mpeg"),
            ("a.unknownext", "application/octet-stream"),
            ("noext", "application/octet-stream"),
            ("UPPER.PNG", "image/png"),
        ] {
            assert_eq!(mime_for_site_file(name), mime, "{name}");
        }
    }
}
