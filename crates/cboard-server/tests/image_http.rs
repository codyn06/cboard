//! Pictures over HTTP (#342): upload and read by hash.

mod common;
use axum::{body::Body, http::header};
use common::*;
use image::{ImageFormat, RgbImage};
use std::io::Cursor;

fn encoded(format: ImageFormat, w: u32, h: u32) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 7]))
        .write_to(&mut out, format)
        .unwrap();
    out.into_inner()
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut crc = 0xffff_ffffu32;
    for &b in kind.iter().chain(data) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&(!crc).to_be_bytes());
    out
}

/// An EXIF block holding an orientation and a GPS pointer, with a findable place name after it.
fn exif(orientation: u16) -> Vec<u8> {
    let mut t = b"II*\0\x08\0\0\0\x02\0".to_vec();
    for (tag, kind, value) in [(0x0112u16, 3u16, u32::from(orientation)), (0x8825, 4, 38)] {
        t.extend_from_slice(&tag.to_le_bytes());
        t.extend_from_slice(&kind.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&value.to_le_bytes());
    }
    t.extend_from_slice(&[0; 4]);
    t.extend_from_slice(b"SECRET-PLACE");
    t
}

fn jpeg_with_exif(orientation: u16) -> Vec<u8> {
    let jpeg = encoded(ImageFormat::Jpeg, 8, 4);
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(&exif(orientation));
    let mut out = jpeg[..2].to_vec();
    out.extend_from_slice(&[0xff, 0xe1]);
    out.extend_from_slice(&(payload.len() as u16 + 2).to_be_bytes());
    out.extend_from_slice(&payload);
    out.extend_from_slice(&jpeg[2..]);
    // What some phones add after the picture: another file, with its own metadata.
    out.extend_from_slice(b"SECRET-PLACE");
    out
}

fn has(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

async fn owner() -> (TestApp, String) {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("Pictures").await;
    (app, p)
}

fn request(
    app: &TestApp,
    p: &str,
    bytes: Vec<u8>,
    content_type: &str,
) -> axum::http::Request<Body> {
    let mut req = app.request("POST", &format!("/v1/projects/{p}/images"), None);
    *req.body_mut() = Body::from(bytes);
    req.headers_mut()
        .insert(header::CONTENT_TYPE, content_type.parse().unwrap());
    req
}

async fn upload(app: &mut TestApp, p: &str, bytes: Vec<u8>) -> Resp {
    let req = request(app, p, bytes, "application/octet-stream");
    app.send(req).await
}

async fn stored(app: &mut TestApp, p: &str, r: &Resp) -> Resp {
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    let asset = r.json()["asset"].as_str().unwrap().to_owned();
    app.get(&format!("/v1/projects/{p}/images/{asset}")).await
}

fn assets(app: &TestApp) -> i64 {
    app.db
        .reader()
        .unwrap()
        .query_row("SELECT count(*) FROM project_assets", [], |r| r.get(0))
        .unwrap()
}

#[tokio::test]
async fn png_jpeg_and_webp_are_stored_by_hash_and_served_as_their_bytes_say() {
    let (mut app, p) = owner().await;
    for (format, mime) in [
        (ImageFormat::Png, "image/png"),
        (ImageFormat::Jpeg, "image/jpeg"),
        (ImageFormat::WebP, "image/webp"),
    ] {
        let bytes = encoded(format, 6, 3);
        // The header lies; the bytes decide.
        let req = request(&app, &p, bytes.clone(), "text/html");
        let r = app.send(req).await;
        let got = stored(&mut app, &p, &r).await;
        let out = r.json();
        assert_eq!(
            (out["mime"].as_str(), out["w"].as_u64(), out["h"].as_u64()),
            (Some(mime), Some(6), Some(3))
        );
        assert_eq!(got.status, 200);
        assert_eq!(got.header("content-type"), Some(mime));
        assert_eq!(got.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(
            got.header("content-security-policy"),
            Some("default-src 'none'; sandbox")
        );
        assert_eq!(got.body, bytes, "{mime} is kept as it came");
    }
    // The same bytes are stored once.
    let bytes = encoded(ImageFormat::Png, 6, 3);
    let r = upload(&mut app, &p, bytes).await;
    assert_eq!((r.status, assets(&app)), (201, 3));
}

#[tokio::test]
async fn anything_else_is_refused_with_a_reason() {
    let (mut app, p) = owner().await;
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>".to_vec();
    let mut damaged = encoded(ImageFormat::Png, 40, 40);
    damaged.truncate(60);
    let mut huge = encoded(ImageFormat::Png, 1, 1)[..8].to_vec();
    let mut header = [30_000u32.to_be_bytes(), 30_000u32.to_be_bytes()].concat();
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    huge.extend(png_chunk(b"IHDR", &header));
    huge.extend(png_chunk(b"IDAT", &[]));
    huge.extend(png_chunk(b"IEND", &[]));
    // An extended WebP header with the animation flag.
    let mut animated = b"RIFF\x16\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
    animated.extend_from_slice(&[0x02, 0, 0, 0, 7, 0, 0, 7, 0, 0]);
    for (bytes, status, code) in [
        (svg, 415, "IMAGE_TYPE"),
        (b"GIF89a\x01\0\x01\0".to_vec(), 415, "IMAGE_TYPE"),
        (b"<html>".to_vec(), 415, "IMAGE_TYPE"),
        (Vec::new(), 415, "IMAGE_TYPE"),
        (damaged, 422, "IMAGE_INVALID"),
        (huge, 422, "IMAGE_TOO_LARGE"),
        (animated, 415, "IMAGE_TYPE"),
        (vec![0x89; 20 * 1024 * 1024 + 1], 413, "BODY_TOO_LARGE"),
    ] {
        let r = upload(&mut app, &p, bytes).await;
        assert_eq!((r.status, r.error().0.as_str()), (status, code));
    }
    assert_eq!(assets(&app), 0);
}

#[tokio::test]
async fn location_metadata_is_dropped_and_the_picture_is_not_reencoded() {
    let (mut app, p) = owner().await;
    let r = upload(&mut app, &p, jpeg_with_exif(1)).await;
    let got = stored(&mut app, &p, &r).await;
    assert!(!has(&got.body, b"SECRET-PLACE") && !has(&got.body, b"Exif"));
    assert_eq!(got.body, encoded(ImageFormat::Jpeg, 8, 4));

    let plain = encoded(ImageFormat::Png, 5, 5);
    let mut tagged = plain[..33].to_vec();
    tagged.extend(png_chunk(b"eXIf", &exif(1)));
    tagged.extend(png_chunk(b"tEXt", b"Comment\0SECRET-PLACE"));
    tagged.extend_from_slice(&plain[33..]);
    tagged.extend_from_slice(b"SECRET-PLACE");
    let r = upload(&mut app, &p, tagged).await;
    assert_eq!(stored(&mut app, &p, &r).await.body, plain);

    let plain = encoded(ImageFormat::WebP, 5, 5);
    let mut chunks = b"VP8X\x0a\0\0\0\x08\0\0\0\x04\0\0\x04\0\0".to_vec();
    chunks.extend_from_slice(&plain[12..]);
    let e = exif(1);
    chunks.extend_from_slice(b"EXIF");
    chunks.extend_from_slice(&(e.len() as u32).to_le_bytes());
    chunks.extend_from_slice(&e);
    let mut tagged = b"RIFF".to_vec();
    tagged.extend_from_slice(&(chunks.len() as u32 + 4).to_le_bytes());
    tagged.extend_from_slice(b"WEBP");
    tagged.extend_from_slice(&chunks);
    let r = upload(&mut app, &p, tagged).await;
    let got = stored(&mut app, &p, &r).await;
    assert!(!has(&got.body, b"SECRET-PLACE") && !has(&got.body, b"EXIF"));
    assert_eq!(image::load_from_memory(&got.body).unwrap().width(), 5);
}

#[tokio::test]
async fn a_rotated_photo_is_stored_upright() {
    let (mut app, p) = owner().await;
    // Orientation 6: the camera was on its side.
    let r = upload(&mut app, &p, jpeg_with_exif(6)).await;
    assert_eq!(
        (r.json()["w"].as_u64(), r.json()["h"].as_u64()),
        (Some(4), Some(8))
    );
    let got = stored(&mut app, &p, &r).await;
    assert!(!has(&got.body, b"SECRET-PLACE") && !has(&got.body, b"Exif"));
    let upright = image::load_from_memory(&got.body).unwrap();
    assert_eq!((upright.width(), upright.height()), (4, 8));
}

#[tokio::test]
async fn upload_and_read_follow_the_scene_rules() {
    let (mut app, p) = owner().await;
    let png = encoded(ImageFormat::Png, 2, 2);
    // Without the CSRF token.
    let token = app.csrf.take();
    let r = upload(&mut app, &p, png.clone()).await;
    assert_eq!(r.status, 403);
    app.csrf = token;
    let r = upload(&mut app, &p, png.clone()).await;
    let asset = r.json()["asset"].as_str().unwrap().to_owned();

    // Another project does not reach it by its hash, and other rows are not served as pictures.
    let other = app.project("Other").await;
    let r = app
        .get(&format!("/v1/projects/{other}/images/{asset}"))
        .await;
    assert_eq!(r.status, 404);
    let r = app.get(&format!("/v1/projects/{p}/images/nothex")).await;
    assert_eq!(r.status, 400);
    let svg = "c".repeat(64);
    app.db
        .write(|c| {
            c.execute(
                "INSERT INTO project_assets
                   (project_id, sha256, mime, asset_kind, byte_size, data, created_by, author_kind)
                 VALUES (?1, ?2, 'image/svg+xml', 'image', 6, CAST('<svg/>' AS BLOB), 'x', 'human')",
                [&p, &svg],
            )
        })
        .unwrap();
    let r = app.get(&format!("/v1/projects/{p}/images/{svg}")).await;
    assert_eq!((r.status, r.error().0.as_str()), (415, "IMAGE_TYPE"));

    // A viewer reads and does not add.
    let viewer = app.user.clone();
    app.set_role(&p, &viewer, Some("viewer"));
    let r = upload(&mut app, &p, encoded(ImageFormat::Png, 3, 3)).await;
    assert_eq!(r.status, 403);
    let r = app.get(&format!("/v1/projects/{p}/images/{asset}")).await;
    assert_eq!(r.status, 200);
}
