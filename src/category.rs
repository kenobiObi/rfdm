//! File categories, used to sort downloads into folders and to filter the list.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Category {
    Video,
    Audio,
    Archive,
    Document,
    Image,
    Software,
    Torrent,
    Other,
}

impl Category {
    pub const ALL: [Category; 8] = [
        Category::Video,
        Category::Audio,
        Category::Archive,
        Category::Document,
        Category::Image,
        Category::Software,
        Category::Torrent,
        Category::Other,
    ];

    /// Sub-folder name used when "organize by category" is enabled.
    pub fn folder(self) -> &'static str {
        match self {
            Category::Video => "Video",
            Category::Audio => "Music",
            Category::Archive => "Archives",
            Category::Document => "Documents",
            Category::Image => "Images",
            Category::Software => "Programs",
            Category::Torrent => "Torrents",
            Category::Other => "Other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Category::Video => "Video",
            Category::Audio => "Audio",
            Category::Archive => "Archives",
            Category::Document => "Documents",
            Category::Image => "Images",
            Category::Software => "Software",
            Category::Torrent => "Torrents",
            Category::Other => "Other",
        }
    }

    /// Guesses the category from a file name's extension.
    pub fn from_name(name: &str) -> Category {
        let ext = match name.rsplit_once('.') {
            Some((_, e)) => e.to_ascii_lowercase(),
            None => return Category::Other,
        };
        match ext.as_str() {
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "mpg" | "mpeg"
            | "3gp" | "ts" | "m2ts" | "ogv" => Category::Video,
            "mp3" | "flac" | "wav" | "aac" | "ogg" | "oga" | "opus" | "m4a" | "wma" | "aiff"
            | "mid" | "midi" => Category::Audio,
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "tgz" | "tbz2" | "lz"
            | "cab" => Category::Archive,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp"
            | "txt" | "rtf" | "epub" | "mobi" | "djvu" | "csv" | "md" => Category::Document,
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "svg" | "tif" | "tiff" | "ico"
            | "heic" | "avif" => Category::Image,
            "exe" | "msi" | "dmg" | "pkg" | "deb" | "rpm" | "appimage" | "apk" | "iso" | "img"
            | "bat" | "sh" | "run" | "flatpak" | "snap" => Category::Software,
            "torrent" | "metalink" | "meta4" => Category::Torrent,
            _ => Category::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_by_extension() {
        assert_eq!(Category::from_name("movie.MKV"), Category::Video);
        assert_eq!(Category::from_name("a.tar.gz"), Category::Archive);
        assert_eq!(Category::from_name("noext"), Category::Other);
        assert_eq!(Category::from_name("setup.exe"), Category::Software);
    }
}
