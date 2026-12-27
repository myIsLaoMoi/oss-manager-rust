pub fn mime(extension: &str) -> &'static str {
    match extension {
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".bmp" => "image/bmp",
        ".webp" => "image/webp",
        ".svg" => "image/svg+xml",
        ".txt" | ".md" | ".log" | ".properties" | ".yml" | ".yaml" => "text/plain",
        ".json" => "application/json",
        ".xml" => "application/xml",
        ".html" | ".htm" => "text/html",
        ".css" => "text/css",
        ".js" => "text/javascript",
        ".pdf" => "application/pdf",
        ".mp4" | ".m4v" => "video/mp4",
        ".webm" => "video/webm",
        ".mov" => "video/quicktime",
        ".mkv" => "video/x-matroska",
        ".avi" => "video/x-msvideo",
        ".ogv" => "video/ogg",
        ".3gp" => "video/3gpp",
        ".flv" => "video/x-flv",
        ".wmv" => "video/x-ms-wmv",
        ".mp3" => "audio/mpeg",
        ".wav" => "audio/wav",
        ".flac" => "audio/flac",
        ".aac" => "audio/aac",
        ".m4a" | ".m4b" => "audio/mp4",
        ".ogg" | ".oga" | ".opus" => "audio/ogg",
        ".weba" => "audio/webm",
        ".wma" => "audio/x-ms-wma",
        ".ape" => "audio/x-ape",
        ".aiff" | ".aif" => "audio/aiff",
        ".mid" | ".midi" => "audio/midi",
        ".amr" => "audio/amr",
        _ => "",
    }
}
pub fn kind(extension: &str) -> &'static str {
    match extension {
        ".png" | ".jpg" | ".jpeg" | ".gif" | ".bmp" | ".webp" | ".svg" | ".ico" => "image",
        ".txt" | ".md" | ".log" | ".json" | ".xml" | ".yml" | ".yaml" | ".properties" | ".java"
        | ".js" | ".ts" | ".css" | ".html" | ".sql" | ".bat" | ".cmd" | ".sh" => "text",
        ".mp4" | ".avi" | ".mkv" | ".mov" | ".wmv" | ".flv" | ".webm" | ".m4v" | ".3gp"
        | ".ogv" => "video",
        ".mp3" | ".wav" | ".flac" | ".aac" | ".ogg" | ".m4a" | ".m4b" | ".oga" | ".opus"
        | ".weba" | ".wma" | ".ape" | ".aiff" | ".aif" | ".mid" | ".midi" | ".amr" => "audio",
        ".zip" | ".rar" | ".7z" | ".tar" | ".gz" | ".bz2" | ".xz" => "archive",
        ".pdf" => "pdf",
        ".doc" | ".docx" | ".xls" | ".xlsx" | ".ppt" | ".pptx" => "office",
        _ => "file",
    }
}

use crate::error::{Code::*, Result};
pub fn ext(name: &str) -> String {
    name.rfind('.')
        .filter(|i| i + 1 < name.len())
        .map(|i| name[i..].to_ascii_lowercase())
        .unwrap_or_default()
}
pub fn sniff(b: &[u8]) -> &'static str {
    let signatures: &[(&[u8], &str)] = &[
        (b"\xff\xd8\xff", ".jpg"),
        (b"\x89PNG\r\n\x1a\n", ".png"),
        (b"GIF87a", ".gif"),
        (b"GIF89a", ".gif"),
        (b"BM", ".bmp"),
        (b"%PDF-", ".pdf"),
        (b"PK\x03\x04", ".zip"),
        (b"\x1f\x8b", ".gz"),
        (b"Rar!", ".rar"),
        (b"7z\xbc\xaf'\x1c", ".7z"),
        (b"ID3", ".mp3"),
        (b"OggS", ".ogg"),
        (b"fLaC", ".flac"),
    ];
    for (sig, ext) in signatures {
        if b.starts_with(sig) {
            return ext;
        }
    }
    if b.starts_with(b"RIFF") {
        match b.get(8..12) {
            Some(b"WEBP") => return ".webp",
            Some(b"WAVE") => return ".wav",
            _ => {}
        }
    }
    if b.len() >= 12 && &b[4..8] == b"ftyp" {
        return ".mp4";
    }
    if b.len() >= 2 && b[0] == 255 && b[1] & 224 == 224 {
        return ".mp3";
    }
    ""
}

pub fn validate(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(FileNameEmpty.into());
    }
    if name.len() > 255 {
        return Err(FileNameTooLong.into());
    }
    if matches!(name, "." | "..") || name.contains(['/', '\\']) {
        return Err(FileNameSeparator.into());
    }
    if name.ends_with([' ','.']) || name.chars().any(|c|c.is_ascii_control() || "<>:\"|?*".contains(c)||
        matches!(c as u32,0xa0|0xad|0xfeff|0x200b..=0x200f|0x202a..=0x202e|0x2060..=0x2064|0x2066..=0x2069)){return Err(FileNameInvalid.into())}
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            base.as_bytes(),
            [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
        )
    {
        return Err(FileNameReserved.into());
    }
    Ok(())
}
pub fn validate_file(name: &str) -> Result<()> {
    validate(name)?;
    let lower = name.to_ascii_lowercase();
    if let Some(id) = lower
        .strip_prefix("oss-file-")
        .or_else(|| lower.strip_prefix("oss-big-file-"))
        && let Some((date, n)) = id.split_once('-')
        && date.len() == 8
        && !n.is_empty()
        && date.bytes().chain(n.bytes()).all(|b| b.is_ascii_digit())
    {
        return Err(FileNameLikeId.into());
    }
    Ok(())
}
