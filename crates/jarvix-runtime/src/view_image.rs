#[cfg(test)]
mod tests;

use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::future::BoxFuture;
use image::{
    DynamicImage, GenericImageView, ImageFormat, ImageReader, Rgb, RgbImage, RgbaImage,
    codecs::jpeg::JpegEncoder, imageops::FilterType,
};
use jarvix_core::{ImageContent, Tool, ToolContext, ToolDefinition, ToolExecution};
use serde::Deserialize;
use serde_json::{Value, json};

pub const VIEW_IMAGE_TOOL: &str = "view_image";

const MAX_FILE_BYTES: u64 = 52_428_800;
const MAX_DECODE_DIMENSION: u32 = 20_000;
const MAX_EDGE: u32 = 2_000;
const MAX_BASE64_BYTES: usize = 4_500_000;
const JPEG_QUALITIES: &[u8] = &[85, 75, 65, 55, 45];
const DOWNSCALE_JPEG_QUALITIES: &[u8] = &[75, 60, 45];
const DOWNSCALE_ROUNDS: usize = 3;

#[derive(Debug, Clone, Copy)]
struct ImageLimits {
    max_file_bytes: u64,
    max_decode_dimension: u32,
    max_edge: u32,
    max_base64_bytes: usize,
}

impl Default for ImageLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: MAX_FILE_BYTES,
            max_decode_dimension: MAX_DECODE_DIMENSION,
            max_edge: MAX_EDGE,
            max_base64_bytes: MAX_BASE64_BYTES,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SupportedFormat {
    Png,
    Jpeg,
    Webp,
    Gif,
}

impl SupportedFormat {
    fn from_image_format(format: ImageFormat) -> Option<Self> {
        match format {
            ImageFormat::Png => Some(Self::Png),
            ImageFormat::Jpeg => Some(Self::Jpeg),
            ImageFormat::WebP => Some(Self::Webp),
            ImageFormat::Gif => Some(Self::Gif),
            _ => None,
        }
    }

    fn to_image_format(self) -> ImageFormat {
        match self {
            Self::Png => ImageFormat::Png,
            Self::Jpeg => ImageFormat::Jpeg,
            Self::Webp => ImageFormat::WebP,
            Self::Gif => ImageFormat::Gif,
        }
    }

    fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Gif => "image/gif",
        }
    }
}

pub struct LoadedImage {
    pub content: ImageContent,
    pub width: u32,
    pub height: u32,
    pub original_width: u32,
    pub original_height: u32,
    pub encoded_bytes: usize,
}

pub fn has_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "gif"
            )
        })
}

pub fn load_image_from_path(cwd: &Path, path: &Path) -> Result<LoadedImage, String> {
    let resolved = resolve_path(cwd, path);
    load_image(&resolved, ImageLimits::default())
}

pub fn encode_rgba_image(width: u32, height: u32, rgba: Vec<u8>) -> Result<LoadedImage, String> {
    encode_rgba_image_with_limits(width, height, rgba, ImageLimits::default())
}

fn encode_rgba_image_with_limits(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    limits: ImageLimits,
) -> Result<LoadedImage, String> {
    if width == 0 || height == 0 {
        return Err("clipboard image is empty".into());
    }
    if width > limits.max_decode_dimension || height > limits.max_decode_dimension {
        return Err(format!(
            "image dimensions {width}x{height} exceed maximum allowed {}px per side",
            limits.max_decode_dimension
        ));
    }
    let image = RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| "clipboard image buffer size did not match dimensions".to_owned())?;
    compress_dynamic_image(
        DynamicImage::ImageRgba8(image),
        width,
        height,
        SupportedFormat::Png,
        limits,
        "clipboard image",
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewImageArgs {
    path: String,
}

pub struct ViewImageTool {
    roots: Vec<PathBuf>,
}

impl ViewImageTool {
    pub fn new(cwd: PathBuf) -> Self {
        Self::for_roots(vec![crate::project::clean_path(&cwd)])
    }
    pub(crate) fn for_roots(roots: Vec<PathBuf>) -> Self {
        Self { roots }
    }
}

impl Tool for ViewImageTool {
    fn supports_parallel(&self, _arguments: &Value) -> bool {
        true
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: VIEW_IMAGE_TOOL.into(),
            description: "Read a local image file (PNG, JPEG, WebP, or GIF) and attach it for visual inspection. Large images are automatically resized and compressed to fit model limits.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Path to a local image file, relative to the workspace or absolute."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        }
    }

    fn requires_image_input(&self) -> bool {
        true
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let args: ViewImageArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(error) => return image_error("invalid arguments", error.to_string(), &context),
            };
            let trimmed = args.path.trim();
            if trimmed.is_empty() {
                return image_error("invalid path", "image path must not be empty", &context);
            }
            if context.cancellation().is_cancelled() {
                return ToolExecution {
                    output: "error: image read cancelled".into(),
                    summary: "cancelled".into(),
                    is_error: true,
                    images: Vec::new(),
                };
            }

            let display_path = trimmed.to_owned();
            let resolved = match crate::project::resolve_path(&self.roots, Path::new(trimmed)) {
                Ok(p) => p,
                Err(e) => return image_error("invalid path", e, &context),
            };
            let outcome =
                tokio::task::spawn_blocking(move || load_image(&resolved, ImageLimits::default()))
                    .await;

            match outcome {
                Ok(Ok(loaded)) => {
                    let dims = if (loaded.width, loaded.height)
                        != (loaded.original_width, loaded.original_height)
                    {
                        format!(
                            "{}x{} -> {}x{}",
                            loaded.original_width,
                            loaded.original_height,
                            loaded.width,
                            loaded.height
                        )
                    } else {
                        format!("{}x{}", loaded.width, loaded.height)
                    };
                    let size = format_byte_size(loaded.encoded_bytes);
                    let output = format!(
                        "Loaded image {display_path} ({dims}, {}, {size})",
                        loaded.content.media_type
                    );
                    context.emit_output(format!("{output}\n"));
                    ToolExecution {
                        output,
                        summary: format!("{dims} · {size}"),
                        is_error: false,
                        images: vec![loaded.content],
                    }
                }
                Ok(Err(error)) => image_error("failed", error, &context),
                Err(error) => {
                    image_error("failed", format!("image task failed: {error}"), &context)
                }
            }
        })
    }
}

fn image_error(
    summary: impl Into<String>,
    message: impl Into<String>,
    context: &ToolContext,
) -> ToolExecution {
    let output = format!("error: {}", message.into());
    context.emit_output(format!("{output}\n"));
    ToolExecution {
        output,
        summary: summary.into(),
        is_error: true,
        images: Vec::new(),
    }
}

fn resolve_path(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn base64_encoded_len(raw_len: usize) -> usize {
    raw_len.div_ceil(3) * 4
}

fn load_image(path: &Path, limits: ImageLimits) -> Result<LoadedImage, String> {
    let metadata =
        fs::metadata(path).map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("`{}` is not a file", path.display()));
    }
    let file_len = metadata.len();
    if file_len == 0 {
        return Err(format!("`{}` is empty", path.display()));
    }
    if file_len > limits.max_file_bytes {
        return Err(format!(
            "`{}` is {} (exceeds {} limit)",
            path.display(),
            format_byte_size(file_len as usize),
            format_byte_size(limits.max_file_bytes as usize)
        ));
    }

    let raw =
        fs::read(path).map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
    let detected = image::guess_format(&raw)
        .map_err(|_| format!("`{}` is not a recognized image file", path.display()))?;
    let format = SupportedFormat::from_image_format(detected).ok_or_else(|| {
        format!(
            "`{}` has unsupported format {detected:?} (expected PNG, JPEG, WebP, or GIF)",
            path.display()
        )
    })?;

    let (orig_w, orig_h) = ImageReader::with_format(Cursor::new(&raw), format.to_image_format())
        .into_dimensions()
        .map_err(|error| format!("cannot read image dimensions: {error}"))?;
    if orig_w > limits.max_decode_dimension || orig_h > limits.max_decode_dimension {
        return Err(format!(
            "image dimensions {orig_w}x{orig_h} exceed maximum allowed {}px per side",
            limits.max_decode_dimension
        ));
    }

    let current = ImageReader::with_format(Cursor::new(&raw), format.to_image_format())
        .decode()
        .map_err(|error| format!("failed to decode image: {error}"))?;

    if orig_w <= limits.max_edge
        && orig_h <= limits.max_edge
        && base64_encoded_len(raw.len()) <= limits.max_base64_bytes
    {
        let encoded_bytes = raw.len();
        return Ok(LoadedImage {
            content: ImageContent {
                media_type: format.media_type().to_owned(),
                data: STANDARD.encode(&raw),
                width: Some(orig_w),
                height: Some(orig_h),
            },
            width: orig_w,
            height: orig_h,
            original_width: orig_w,
            original_height: orig_h,
            encoded_bytes,
        });
    }

    compress_dynamic_image(
        current,
        orig_w,
        orig_h,
        format,
        limits,
        &format!("`{}`", path.display()),
    )
}

fn compress_dynamic_image(
    mut current: DynamicImage,
    orig_w: u32,
    orig_h: u32,
    format: SupportedFormat,
    limits: ImageLimits,
    label: &str,
) -> Result<LoadedImage, String> {
    current = current.resize(
        orig_w.min(limits.max_edge),
        orig_h.min(limits.max_edge),
        FilterType::Lanczos3,
    );

    if format != SupportedFormat::Jpeg {
        let png = encode_png(&current)?;
        if base64_encoded_len(png.len()) <= limits.max_base64_bytes {
            let (width, height) = current.dimensions();
            return Ok(LoadedImage {
                encoded_bytes: png.len(),
                content: ImageContent {
                    media_type: "image/png".to_owned(),
                    data: STANDARD.encode(&png),
                    width: Some(width),
                    height: Some(height),
                },
                width,
                height,
                original_width: orig_w,
                original_height: orig_h,
            });
        }
    }

    if let Some((jpeg, width, height)) =
        try_jpeg_qualities(&current, JPEG_QUALITIES, limits.max_base64_bytes)?
    {
        return Ok(LoadedImage {
            encoded_bytes: jpeg.len(),
            content: ImageContent {
                media_type: "image/jpeg".to_owned(),
                data: STANDARD.encode(&jpeg),
                width: Some(width),
                height: Some(height),
            },
            width,
            height,
            original_width: orig_w,
            original_height: orig_h,
        });
    }

    for _ in 0..DOWNSCALE_ROUNDS {
        let (w, h) = current.dimensions();
        let edge = w.max(h);
        let next_edge = (edge * 3 / 4).clamp(1, edge);
        current = current.resize(next_edge, next_edge, FilterType::Lanczos3);
        if let Some((jpeg, width, height)) =
            try_jpeg_qualities(&current, DOWNSCALE_JPEG_QUALITIES, limits.max_base64_bytes)?
        {
            return Ok(LoadedImage {
                encoded_bytes: jpeg.len(),
                content: ImageContent {
                    media_type: "image/jpeg".to_owned(),
                    data: STANDARD.encode(&jpeg),
                    width: Some(width),
                    height: Some(height),
                },
                width,
                height,
                original_width: orig_w,
                original_height: orig_h,
            });
        }
    }

    Err(format!(
        "image {label} could not be compressed below {} base64 limit",
        format_byte_size(limits.max_base64_bytes)
    ))
}

fn encode_png(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .map_err(|error| format!("failed to encode PNG: {error}"))?;
    Ok(out)
}

fn to_rgb8_flattened(image: &DynamicImage) -> RgbImage {
    let rgba = image.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let [r, g, b, a] = px.0;
        let alpha = u16::from(a);
        let inv = 255 - alpha;
        let blend = |c: u8| ((u16::from(c) * alpha + 255 * inv + 127) / 255) as u8;
        rgb.put_pixel(x, y, Rgb([blend(r), blend(g), blend(b)]));
    }
    rgb
}

fn try_jpeg_qualities(
    image: &DynamicImage,
    qualities: &[u8],
    max_base64_bytes: usize,
) -> Result<Option<(Vec<u8>, u32, u32)>, String> {
    let rgb = to_rgb8_flattened(image);
    let (width, height) = rgb.dimensions();
    for &quality in qualities {
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, quality)
            .encode_image(&rgb)
            .map_err(|error| format!("failed to encode JPEG: {error}"))?;
        if base64_encoded_len(out.len()) <= max_base64_bytes {
            return Ok(Some((out, width, height)));
        }
    }
    Ok(None)
}

pub fn format_byte_size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}
