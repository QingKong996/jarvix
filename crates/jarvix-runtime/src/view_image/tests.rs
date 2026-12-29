use std::{fs, io::Cursor, path::Path};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, GenericImageView, ImageBuffer, ImageFormat, ImageReader, Rgb, RgbImage, Rgba,
    RgbaImage, codecs::jpeg::JpegEncoder,
};
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, ModelAdapter, ModelEvent, ModelOptions,
    ModelRequest, ModelStream, TextContent, Tool, ToolCallContent, TurnEventKind, TurnExitReason,
    TurnRequest,
};
use serde_json::json;
use tempfile::tempdir;

use super::{
    ImageLimits, MAX_BASE64_BYTES, MAX_DECODE_DIMENSION, MAX_FILE_BYTES, VIEW_IMAGE_TOOL,
    ViewImageTool, base64_encoded_len, encode_rgba_image, encode_rgba_image_with_limits,
    format_byte_size, has_image_extension, load_image, load_image_from_path, resolve_path,
    to_rgb8_flattened,
};

fn write_png(path: &Path, width: u32, height: u32) {
    let mut img = RgbImage::new(width, height);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgb([((x * 7) % 256) as u8, ((y * 13) % 256) as u8, 128]);
    }
    DynamicImage::ImageRgb8(img)
        .save_with_format(path, ImageFormat::Png)
        .unwrap();
}

fn write_noisy_png(path: &Path, width: u32, height: u32) {
    let mut state = 0x1234_5678_9abc_def0_u64;
    let mut next_byte = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 33) as u8
    };
    let img = ImageBuffer::from_fn(width, height, |_, _| {
        Rgb([next_byte(), next_byte(), next_byte()])
    });
    DynamicImage::ImageRgb8(img)
        .save_with_format(path, ImageFormat::Png)
        .unwrap();
}

fn write_rgba_png(path: &Path, width: u32, height: u32) {
    let mut img = RgbaImage::new(width, height);
    for (x, y, px) in img.enumerate_pixels_mut() {
        if x < width / 2 {
            *px = Rgba([0, 0, 0, 0]);
        } else {
            let v = ((x.wrapping_mul(31) ^ y.wrapping_mul(17)) % 256) as u8;
            *px = Rgba([v, v.wrapping_mul(3), 200, 255]);
        }
    }
    DynamicImage::ImageRgba8(img)
        .save_with_format(path, ImageFormat::Png)
        .unwrap();
}

#[test]
fn passthrough_preserves_small_png_jpeg_webp_and_gif_bytes() {
    let dir = tempdir().unwrap();

    let png_path = dir.path().join("small.png");
    write_png(&png_path, 32, 24);
    let raw_png = fs::read(&png_path).unwrap();
    let loaded_png = load_image(&png_path, ImageLimits::default()).unwrap();
    assert_eq!(loaded_png.content.media_type, "image/png");
    assert_eq!(loaded_png.content.width, Some(32));
    assert_eq!(loaded_png.content.height, Some(24));
    assert_eq!(loaded_png.content.data, STANDARD.encode(&raw_png));

    let jpg_path = dir.path().join("small.jpg");
    let mut jpg_bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut jpg_bytes, 85)
        .encode_image(&RgbImage::from_pixel(20, 16, Rgb([10, 20, 30])))
        .unwrap();
    fs::write(&jpg_path, &jpg_bytes).unwrap();
    let loaded_jpg = load_image(&jpg_path, ImageLimits::default()).unwrap();
    assert_eq!(loaded_jpg.content.media_type, "image/jpeg");
    assert_eq!(loaded_jpg.content.data, STANDARD.encode(&jpg_bytes));

    let webp_path = dir.path().join("small.webp");
    DynamicImage::ImageRgb8(RgbImage::from_pixel(16, 12, Rgb([1, 2, 3])))
        .save_with_format(&webp_path, ImageFormat::WebP)
        .unwrap();
    let loaded_webp = load_image(&webp_path, ImageLimits::default()).unwrap();
    assert_eq!(loaded_webp.content.media_type, "image/webp");

    let gif_path = dir.path().join("small.gif");
    DynamicImage::ImageRgba8(RgbaImage::from_pixel(10, 10, Rgba([9, 8, 7, 255])))
        .save_with_format(&gif_path, ImageFormat::Gif)
        .unwrap();
    let loaded_gif = load_image(&gif_path, ImageLimits::default()).unwrap();
    assert_eq!(loaded_gif.content.media_type, "image/gif");
}

#[test]
fn resizes_oversized_png_keeping_png_when_compact_and_jpeg_ladder_otherwise() {
    let dir = tempdir().unwrap();
    let limits = ImageLimits {
        max_edge: 200,
        ..ImageLimits::default()
    };

    let solid_large = dir.path().join("wide.png");
    DynamicImage::ImageRgb8(RgbImage::from_pixel(240, 120, Rgb([240, 240, 240])))
        .save_with_format(&solid_large, ImageFormat::Png)
        .unwrap();
    let resized_png = load_image(&solid_large, limits).unwrap();
    assert_eq!(resized_png.content.media_type, "image/png");
    assert_eq!(resized_png.original_width, 240);
    assert_eq!(resized_png.original_height, 120);
    assert_eq!(resized_png.content.width, Some(200));
    assert_eq!(resized_png.content.height, Some(100));

    let tall_large = dir.path().join("tall.png");
    DynamicImage::ImageRgb8(RgbImage::from_pixel(120, 240, Rgb([20, 40, 60])))
        .save_with_format(&tall_large, ImageFormat::Png)
        .unwrap();
    let resized_tall = load_image(&tall_large, limits).unwrap();
    assert_eq!(resized_tall.content.width, Some(100));
    assert_eq!(resized_tall.content.height, Some(200));

    let wide_jpg = dir.path().join("wide.jpg");
    let mut big_jpg = Vec::new();
    JpegEncoder::new_with_quality(&mut big_jpg, 85)
        .encode_image(&RgbImage::from_pixel(240, 120, Rgb([100, 120, 140])))
        .unwrap();
    fs::write(&wide_jpg, &big_jpg).unwrap();
    let resized_jpg = load_image(&wide_jpg, limits).unwrap();
    assert_eq!(resized_jpg.content.media_type, "image/jpeg");
    assert_eq!(resized_jpg.content.width, Some(200));
    assert_eq!(resized_jpg.content.height, Some(100));

    let noisy = dir.path().join("noisy.png");
    write_noisy_png(&noisy, 400, 400);
    let raw_len = fs::read(&noisy).unwrap().len();
    let tight_limits = ImageLimits {
        max_file_bytes: MAX_FILE_BYTES,
        max_decode_dimension: MAX_DECODE_DIMENSION,
        max_edge: 400,
        max_base64_bytes: base64_encoded_len(raw_len / 5),
    };
    let jpeg_loaded = load_image(&noisy, tight_limits).unwrap();
    assert_eq!(jpeg_loaded.content.media_type, "image/jpeg");
    assert!(jpeg_loaded.content.data.len() <= tight_limits.max_base64_bytes);

    let noisy_rect = dir.path().join("noisy_rect.png");
    write_noisy_png(&noisy_rect, 400, 320);
    let rect_img = ImageReader::open(&noisy_rect).unwrap().decode().unwrap();
    let mut rect_q45 = Vec::new();
    JpegEncoder::new_with_quality(&mut rect_q45, 45)
        .encode_image(&rect_img.to_rgb8())
        .unwrap();
    let tighter_limits = ImageLimits {
        max_file_bytes: MAX_FILE_BYTES,
        max_decode_dimension: MAX_DECODE_DIMENSION,
        max_edge: 400,
        max_base64_bytes: base64_encoded_len(rect_q45.len()) - 4,
    };
    let downscaled = load_image(&noisy_rect, tighter_limits).unwrap();
    assert_eq!(downscaled.content.media_type, "image/jpeg");
    assert_eq!(downscaled.content.width, Some(300));
    assert_eq!(downscaled.content.height, Some(240));
    assert!(downscaled.content.data.len() <= tighter_limits.max_base64_bytes);

    let impossible = ImageLimits {
        max_file_bytes: MAX_FILE_BYTES,
        max_decode_dimension: MAX_DECODE_DIMENSION,
        max_edge: 400,
        max_base64_bytes: 128,
    };
    let err = load_image(&noisy, impossible)
        .err()
        .expect("impossible budget must fail rather than falling back to oversized original");
    assert!(err.contains("could not be compressed"));
}

#[test]
fn transparent_png_flattens_onto_white_when_converted_to_jpeg() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("alpha.png");
    write_rgba_png(&path, 256, 256);
    let raw_len = fs::read(&path).unwrap().len();
    let limits = ImageLimits {
        max_file_bytes: MAX_FILE_BYTES,
        max_decode_dimension: MAX_DECODE_DIMENSION,
        max_edge: 256,
        max_base64_bytes: base64_encoded_len(raw_len / 2),
    };
    let loaded = load_image(&path, limits).unwrap();
    assert_eq!(loaded.content.media_type, "image/jpeg");
    let decoded_bytes = STANDARD.decode(&loaded.content.data).unwrap();
    let decoded = ImageReader::new(Cursor::new(&decoded_bytes))
        .with_guessed_format()
        .unwrap()
        .decode()
        .unwrap();
    let px = decoded.get_pixel(4, 4).0;
    assert!(px[0] > 240 && px[1] > 240 && px[2] > 240, "got {px:?}");

    let mut sample = RgbaImage::new(3, 1);
    sample.put_pixel(0, 0, Rgba([0, 0, 0, 0]));
    sample.put_pixel(1, 0, Rgba([0, 100, 200, 128]));
    sample.put_pixel(2, 0, Rgba([10, 20, 30, 255]));
    let flat = to_rgb8_flattened(&DynamicImage::ImageRgba8(sample));
    assert_eq!(flat.get_pixel(0, 0).0, [255, 255, 255]);
    assert_eq!(flat.get_pixel(1, 0).0, [127, 177, 227]);
    assert_eq!(flat.get_pixel(2, 0).0, [10, 20, 30]);
}

#[test]
fn rejects_missing_directory_empty_oversized_unsupported_and_huge_header() {
    let dir = tempdir().unwrap();

    assert!(load_image(&dir.path().join("missing.png"), ImageLimits::default()).is_err());
    assert!(load_image(dir.path(), ImageLimits::default()).is_err());

    let empty = dir.path().join("empty.png");
    fs::write(&empty, b"").unwrap();
    assert!(load_image(&empty, ImageLimits::default()).is_err());

    let text = dir.path().join("not_image.png");
    fs::write(&text, b"hello world").unwrap();
    assert!(load_image(&text, ImageLimits::default()).is_err());

    let valid_noisy = dir.path().join("valid_noisy.png");
    write_noisy_png(&valid_noisy, 128, 128);
    let mut truncated_bytes = fs::read(&valid_noisy).unwrap();
    truncated_bytes.truncate(truncated_bytes.len() / 2);
    let truncated_png = dir.path().join("truncated.png");
    fs::write(&truncated_png, &truncated_bytes).unwrap();
    let truncated_err = load_image(&truncated_png, ImageLimits::default())
        .err()
        .expect("truncated PNG with intact IHDR must fail decode instead of passing through");
    assert!(truncated_err.contains("failed to decode image"));

    let small = dir.path().join("ok.png");
    write_png(&small, 16, 16);
    let exact_len = fs::metadata(&small).unwrap().len();
    assert!(
        load_image(
            &small,
            ImageLimits {
                max_file_bytes: exact_len,
                max_decode_dimension: 16,
                max_edge: 16,
                max_base64_bytes: base64_encoded_len(exact_len as usize),
            }
        )
        .is_ok()
    );
    assert!(
        load_image(
            &small,
            ImageLimits {
                max_file_bytes: exact_len - 1,
                ..ImageLimits::default()
            }
        )
        .is_err()
    );

    let wide = dir.path().join("wide_small.png");
    write_png(&wide, 32, 8);
    let tall = dir.path().join("tall_small.png");
    write_png(&tall, 8, 32);
    let dim_limit = ImageLimits {
        max_decode_dimension: 16,
        ..ImageLimits::default()
    };
    assert!(load_image(&wide, dim_limit).is_err());
    assert!(load_image(&tall, dim_limit).is_err());

    assert_eq!(format_byte_size(512), "512 B");
    assert_eq!(format_byte_size(1023), "1023 B");
    assert_eq!(format_byte_size(1024), "1.0 KB");
    assert_eq!(format_byte_size(2048), "2.0 KB");
    assert_eq!(format_byte_size(1024 * 1024), "1.00 MB");
    assert_eq!(format_byte_size(2 * 1024 * 1024), "2.00 MB");
    assert_eq!(MAX_FILE_BYTES, 50 * 1024 * 1024);
    assert_eq!(base64_encoded_len(3), 4);
    assert_eq!(base64_encoded_len(4), 8);
    assert!(base64_encoded_len(3_375_000) <= MAX_BASE64_BYTES);

    let abs = dir.path().join("abs.png");
    assert_eq!(resolve_path(dir.path(), &abs), abs);
    assert_eq!(
        resolve_path(dir.path(), Path::new("rel.png")),
        dir.path().join("rel.png")
    );
}

#[tokio::test]
async fn view_image_tool_executes_and_validates_through_core_and_renders_card() {
    struct StepAdapter(std::sync::atomic::AtomicUsize);

    impl ModelAdapter for StepAdapter {
        fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
            let step = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let msg = if step == 0 {
                AssistantMessage {
                    content: vec![
                        AssistantContent::ToolCall(ToolCallContent {
                            call_id: "c1".into(),
                            name: VIEW_IMAGE_TOOL.into(),
                            arguments: json!({ "path": "pic.png" }),
                        }),
                        AssistantContent::ToolCall(ToolCallContent {
                            call_id: "c1b".into(),
                            name: VIEW_IMAGE_TOOL.into(),
                            arguments: json!({ "path": "huge.png" }),
                        }),
                        AssistantContent::ToolCall(ToolCallContent {
                            call_id: "c1c".into(),
                            name: VIEW_IMAGE_TOOL.into(),
                            arguments: json!({ "path": "missing.png" }),
                        }),
                        AssistantContent::ToolCall(ToolCallContent {
                            call_id: "c2".into(),
                            name: VIEW_IMAGE_TOOL.into(),
                            arguments: json!({ "path": "   " }),
                        }),
                        AssistantContent::ToolCall(ToolCallContent {
                            call_id: "c3".into(),
                            name: VIEW_IMAGE_TOOL.into(),
                            arguments: json!({ "wrong": 1 }),
                        }),
                    ],
                }
            } else {
                AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent { text: "ok".into() })],
                }
            };
            Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(msg))]))
        }
    }

    let dir = tempdir().unwrap();
    write_png(&dir.path().join("pic.png"), 64, 48);
    DynamicImage::ImageRgb8(RgbImage::from_pixel(2400, 1200, Rgb([230, 230, 230])))
        .save_with_format(dir.path().join("huge.png"), ImageFormat::Png)
        .unwrap();
    let tool = ViewImageTool::new(dir.path().to_path_buf());
    assert!(tool.supports_parallel(&json!({"path":"small.png"})));
    assert!(tool.requires_image_input());
    assert_eq!(tool.definition().name, VIEW_IMAGE_TOOL);

    let core = Core::new(StepAdapter(std::sync::atomic::AtomicUsize::new(0))).with_tool(tool);
    let mut events = core.subscribe();
    let turn = core
        .take_turn(
            TurnRequest::new("vision", "inspect").with_options(ModelOptions {
                supports_images: true,
                ..ModelOptions::default()
            }),
        )
        .unwrap();
    loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id == turn
            && let TurnEventKind::Exited(reason) = ev.kind
        {
            assert_eq!(reason, TurnExitReason::Completed);
            break;
        }
    }

    let results: Vec<_> = core
        .history()
        .into_iter()
        .filter_map(|m| match m {
            Message::ToolResult(r) => Some(r),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 5);
    assert!(!results[0].is_error);
    assert!(results[0].has_images());
    assert!(results[0].text_body().contains("64x48"));
    assert!(!results[1].is_error);
    assert!(results[1].has_images());
    assert!(results[1].text_body().contains("2400x1200 -> 2000x1000"));
    assert!(results[2].is_error);
    assert!(results[3].is_error);
    assert!(results[4].is_error);
}

#[test]
fn shared_image_helpers_handle_extensions_media_types_paths_and_clipboard_rgba() {
    assert!(has_image_extension(Path::new("a.png")));
    assert!(has_image_extension(Path::new("a.JPG")));
    assert!(has_image_extension(Path::new("a.jpeg")));
    assert!(has_image_extension(Path::new("a.WebP")));
    assert!(has_image_extension(Path::new("a.gif")));
    assert!(!has_image_extension(Path::new("a.txt")));
    assert!(!has_image_extension(Path::new("no_ext")));

    let dir = tempdir().unwrap();
    write_png(&dir.path().join("rel.png"), 20, 12);
    let loaded = load_image_from_path(dir.path(), Path::new("rel.png")).unwrap();
    assert_eq!((loaded.width, loaded.height), (20, 12));
    assert_eq!(loaded.content.media_type, "image/png");

    let rgba = vec![255_u8; 4 * 16 * 12];
    let cb = encode_rgba_image(16, 12, rgba).unwrap();
    assert_eq!(cb.content.media_type, "image/png");
    assert_eq!((cb.width, cb.height), (16, 12));
    assert_eq!((cb.original_width, cb.original_height), (16, 12));

    let wide_rgba = vec![128_u8; 4 * 40 * 20];
    let resized = encode_rgba_image_with_limits(
        40,
        20,
        wide_rgba,
        ImageLimits {
            max_edge: 20,
            ..ImageLimits::default()
        },
    )
    .unwrap();
    assert_eq!((resized.width, resized.height), (20, 10));
    assert_eq!((resized.original_width, resized.original_height), (40, 20));

    let tall_rgba = vec![128_u8; 4 * 20 * 40];
    let resized_tall = encode_rgba_image_with_limits(
        20,
        40,
        tall_rgba,
        ImageLimits {
            max_edge: 20,
            ..ImageLimits::default()
        },
    )
    .unwrap();
    assert_eq!((resized_tall.width, resized_tall.height), (10, 20));

    assert!(
        encode_rgba_image(0, 10, Vec::new())
            .err()
            .is_some_and(|e| e.contains("clipboard image is empty"))
    );
    assert!(
        encode_rgba_image(10, 0, Vec::new())
            .err()
            .is_some_and(|e| e.contains("clipboard image is empty"))
    );
    assert!(encode_rgba_image(4, 4, vec![0; 10]).is_err());
    assert!(
        encode_rgba_image_with_limits(
            16,
            16,
            vec![0; 4 * 16 * 16],
            ImageLimits {
                max_decode_dimension: 16,
                ..ImageLimits::default()
            }
        )
        .is_ok()
    );
    assert!(
        encode_rgba_image_with_limits(
            32,
            8,
            vec![0; 4 * 32 * 8],
            ImageLimits {
                max_decode_dimension: 16,
                ..ImageLimits::default()
            }
        )
        .is_err()
    );
    assert!(
        encode_rgba_image_with_limits(
            8,
            32,
            vec![0; 4 * 8 * 32],
            ImageLimits {
                max_decode_dimension: 16,
                ..ImageLimits::default()
            }
        )
        .is_err()
    );
}
