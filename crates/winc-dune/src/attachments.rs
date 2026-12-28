//! 显式添加的文件路径与图片附件校验、base64 编解码与 Prompt 内容块构造。

use std::fs::File;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};
use winc_config::Json;

use crate::protocol::TurnImage;

/// 单张图片最大字节数（2.8 MB）。
pub const MAX_IMAGE_BYTES: usize = 2_800_000;
/// 最多附加图片数量。
pub const MAX_IMAGES: usize = 8;
/// 单条消息图片总大小上限（12 MB）。
pub const MAX_IMAGE_TOTAL: usize = 12_000_000;

/// 支持的图片 MIME 类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageMime {
    /// PNG 图片。
    Png,
    /// JPEG 图片。
    Jpeg,
    /// GIF 图片。
    Gif,
    /// WebP 图片。
    Webp,
}

impl ImageMime {
    /// 返回 MIME 字符串。
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }

    /// 从 MIME 字符串解析。
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "image/png" => Some(Self::Png),
            "image/jpeg" => Some(Self::Jpeg),
            "image/gif" => Some(Self::Gif),
            "image/webp" => Some(Self::Webp),
            _ => None,
        }
    }
}

/// 一张已校验的图片附件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageAttachment {
    /// 在草稿中引用的占位标记（如 `[#image1]`）。
    pub token: String,
    /// MIME 类型。
    pub mime: ImageMime,
    /// Base64 编码的图片数据。
    pub data: String,
    /// 显示文件名。
    pub name: String,
    /// 原始字节长度。
    pub size: usize,
}

impl ImageAttachment {
    /// 生成与图片内容对应的缓存键。
    #[must_use]
    pub fn asset_key(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.mime.as_str().as_bytes());
        hasher.update(self.data.as_bytes());
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(37);
        hex.push_str("chat-");
        for b in &digest[..16] {
            use std::fmt::Write;
            let _ = write!(hex, "{b:02x}");
        }
        hex
    }
}

/// 根据文件头魔数识别图片类型。
#[must_use]
pub fn image_mime(bytes: &[u8]) -> Option<ImageMime> {
    if bytes.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]) {
        return Some(ImageMime::Png);
    }
    if bytes.len() >= 3 && bytes[0] == 255 && bytes[1] == 216 && bytes[2] == 255 {
        return Some(ImageMime::Jpeg);
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some(ImageMime::Gif);
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(ImageMime::Webp);
    }
    None
}

/// 纯 Rust base64 编码。
#[must_use]
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// 纯 Rust base64 解码。
#[must_use]
pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks_exact(4) {
        let v0 = b64_val(chunk[0])?;
        let v1 = b64_val(chunk[1])?;
        out.push((v0 << 2) | (v1 >> 4));
        if chunk[2] != b'=' {
            let v2 = b64_val(chunk[2])?;
            out.push((v1 << 4) | (v2 >> 2));
            if chunk[3] != b'=' {
                let v3 = b64_val(chunk[3])?;
                out.push((v2 << 6) | v3);
            }
        } else if chunk[3] != b'=' {
            return None;
        }
    }
    Some(out)
}

/// 检查用户显式选择的本地路径：如果是支持的图片则返回图片数据，否则返回原路径。
#[derive(Debug, Clone)]
pub enum InspectedAttachment {
    /// 普通文件路径引用。
    Path(String),
    /// 图片附件（待分配 `[#imageN]` token）。
    Image {
        /// MIME 类型。
        mime: ImageMime,
        /// Base64 数据。
        data: String,
        /// 文件名。
        name: String,
        /// 字节大小。
        size: usize,
    },
}

/// 检查并读取显式传入的绝对文件路径。
///
/// # Errors
/// 当路径非法、图片超过大小上限或已知图片文件读取失败时返回错误。
pub fn inspect_attachment(path_str: &str) -> Result<InspectedAttachment, String> {
    if path_str.is_empty() || path_str.contains('\0') {
        return Err("Expected a local absolute file path.".to_owned());
    }
    let path = Path::new(path_str);
    if !path.is_absolute() {
        return Err("Expected a local absolute file path.".to_owned());
    }
    let looks_like_image = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp"));

    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(err) => {
            if looks_like_image {
                return Err(format!("Cannot read image: {err}"));
            }
            return Ok(InspectedAttachment::Path(path_str.to_owned()));
        }
    };
    if !meta.is_file() {
        return Ok(InspectedAttachment::Path(path_str.to_owned()));
    }
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(err) => {
            if looks_like_image {
                return Err(format!("Cannot open image: {err}"));
            }
            return Ok(InspectedAttachment::Path(path_str.to_owned()));
        }
    };
    let mut head = [0u8; 12];
    let n = file
        .read(&mut head)
        .map_err(|err| format!("Cannot read file header: {err}"))?;
    let Some(mime) = image_mime(&head[..n]) else {
        return Ok(InspectedAttachment::Path(path_str.to_owned()));
    };
    let name = path
        .file_name()
        .map_or_else(|| "Pasted image".to_owned(), |s| s.to_string_lossy().into_owned());
    if meta.len() > MAX_IMAGE_BYTES as u64 {
        return Err(format!("Image exceeds 2.8 MB: {name}"));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    bytes.extend_from_slice(&head[..n]);
    file.take((MAX_IMAGE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("Cannot read image: {err}"))?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!("Image exceeds 2.8 MB: {name}"));
    }
    let size = bytes.len();
    Ok(InspectedAttachment::Image {
        mime,
        data: base64_encode(&bytes),
        name,
        size,
    })
}

/// 为新图片分配未冲突的 `[#imageN]` 标记并检查数量与总大小限制。
///
/// # Errors
/// 超过图片数量上限（8 张）或总大小上限（12 MB）时返回错误。
pub fn attach_image(
    existing: &[ImageAttachment],
    draft: &str,
    mime: ImageMime,
    data: String,
    name: String,
    size: usize,
) -> Result<ImageAttachment, String> {
    let total: usize = existing.iter().map(|i| i.size).sum();
    if existing.len() >= MAX_IMAGES || total + size > MAX_IMAGE_TOTAL {
        return Err("Too many image attachments (8 images / 12 MB total).".to_owned());
    }
    let mut n = 1usize;
    let token = loop {
        let candidate = format!("[#image{n}]");
        if !existing.iter().any(|i| i.token == candidate) && !draft.contains(&candidate) {
            break candidate;
        }
        n += 1;
    };
    Ok(ImageAttachment {
        token,
        mime,
        data,
        name,
        size,
    })
}

/// 在草稿末尾追加一个引用（自动补前置与后置空格）。
#[must_use]
pub fn append_reference(draft: &str, value: &str) -> String {
    let mut out = String::with_capacity(draft.len() + value.len() + 2);
    out.push_str(draft);
    if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
        out.push(' ');
    }
    out.push_str(value);
    out.push(' ');
    out
}

/// 从草稿中移除某个 `[#imageN]` 标记。
#[must_use]
pub fn remove_reference(draft: &str, token: &str) -> String {
    draft.replace(token, "").trim_start_matches([' ', '\t']).to_owned()
}

/// 若路径含空白或引号则加 JSON 引号。
#[must_use]
pub fn format_path(path: &str) -> String {
    if path.contains(char::is_whitespace) || path.contains('"') {
        Json::String(path.to_owned()).write(0)
    } else {
        path.to_owned()
    }
}

/// 提取草稿中实际引用的图片附件列表（按出现顺序去重）。
#[must_use]
pub fn image_blocks<'a>(draft: &str, images: &'a [ImageAttachment]) -> Vec<&'a ImageAttachment> {
    let mut seen = Vec::new();
    let mut out = Vec::new();
    let mut rest = draft;
    while let Some(idx) = rest.find("[#image") {
        rest = &rest[idx..];
        if let Some(end) = rest.find(']') {
            let token = &rest[..=end];
            let digits = &token["[#image".len()..end];
            if !digits.is_empty()
                && digits.chars().all(|c| c.is_ascii_digit())
                && !seen.contains(&token)
                && let Some(img) = images.iter().find(|i| i.token == token)
            {
                seen.push(token);
                out.push(img);
            }
            rest = &rest[end + 1..];
        } else {
            break;
        }
    }
    out
}

/// 构造 `prompt/send` 的 `prompt` 字段：有引用图片时返回内容块数组，否则返回纯字符串。
#[must_use]
pub fn make_prompt_json(draft: &str, images: &[ImageAttachment], full_text: &str) -> Json {
    let selected = image_blocks(draft, images);
    if selected.is_empty() {
        return Json::String(full_text.to_owned());
    }
    let mut blocks = Vec::with_capacity(selected.len() + 1);
    blocks.push(Json::object([
        ("type", Json::String("text".to_owned())),
        ("text", Json::String(full_text.to_owned())),
    ]));
    for img in selected {
        blocks.push(Json::object([
            ("type", Json::String("image".to_owned())),
            ("data", Json::String(img.data.clone())),
            ("mimeType", Json::String(img.mime.as_str().to_owned())),
        ]));
    }
    Json::Array(blocks)
}

/// 从守护进程持久化的 [`TurnImage`] 还原为附件信息。
#[must_use]
pub fn from_stored_image(item: &TurnImage) -> Option<ImageAttachment> {
    let rest = item.data_url.strip_prefix("data:")?;
    let (mime_str, data) = rest.split_once(";base64,")?;
    let mime = ImageMime::parse(mime_str)?;
    let bytes = base64_decode(data)?;
    if bytes.len() > MAX_IMAGE_BYTES || image_mime(&bytes) != Some(mime) {
        return None;
    }
    Some(ImageAttachment {
        token: item.token.clone(),
        mime,
        data: data.to_owned(),
        name: item.name.clone().unwrap_or_else(|| "Image".to_owned()),
        size: bytes.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        for raw in [&b""[..], b"a", b"ab", b"abc", b"hello world!"] {
            let enc = base64_encode(raw);
            if raw.is_empty() {
                assert_eq!(enc, "");
            } else {
                assert_eq!(base64_decode(&enc).unwrap(), raw);
            }
        }
    }

    #[test]
    fn image_mime_detection() {
        assert_eq!(
            image_mime(&[137, 80, 78, 71, 13, 10, 26, 10, 0]),
            Some(ImageMime::Png)
        );
        assert_eq!(image_mime(&[255, 216, 255, 224]), Some(ImageMime::Jpeg));
        assert_eq!(image_mime(b"GIF89a......"), Some(ImageMime::Gif));
        assert_eq!(image_mime(b"RIFF\x00\x00\x00\x00WEBP"), Some(ImageMime::Webp));
        assert_eq!(image_mime(b"not an image"), None);
    }

    #[test]
    fn attach_and_make_prompt() {
        let img = attach_image(&[], "look", ImageMime::Png, "AAAA".to_owned(), "a.png".to_owned(), 3)
            .unwrap();
        assert_eq!(img.token, "[#image1]");
        let draft = append_reference("look", &img.token);
        assert_eq!(draft, "look [#image1] ");
        let payload = make_prompt_json(&draft, &[img], "look [#image1]");
        assert_eq!(payload.as_array().unwrap().len(), 2);
    }
}
