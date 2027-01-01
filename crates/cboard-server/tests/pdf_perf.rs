//! Release-mode times and process memory for a long PDF (#457): `cargo test --release -p
//! cboard-server --features pdf --test pdf_perf -- --ignored --nocapture`. Prints figures and
//! asserts none. For the figures without the page cache, set `PAGE_CACHE_BYTES` to 0 and run again.
#![cfg(feature = "pdf")]

mod common;
use axum::{body::Body, http::header};
use cboard_server::pdf::{self as srv, PdfService};
use common::*;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const PAGES: usize = 200;

/// Letter pages of text and curves, every fourth with a picture of its own.
fn long_pdf() -> Vec<u8> {
    let mut objs: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        Vec::new(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    let stream = |dict: String, data: &[u8]| {
        let mut o = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        o.extend_from_slice(data);
        o.extend_from_slice(b"\nendstream");
        o
    };
    let (mut kids, mut seed) = (Vec::new(), 1u32);
    for page in 0..PAGES {
        let mut content = String::new();
        for line in 0..45 {
            content += &format!(
                "BT /F 10 Tf 54 {} Td (Page {page} line {line}: the quick brown fox jumps over the \
                 lazy dog, 0123456789 times.) Tj ET\n",
                740 - 12 * line
            );
        }
        for i in 0..60 {
            let (x, y) = (54 + (i * 37 + page * 11) % 500, 40 + (i * 53) % 150);
            content += &format!(
                "0.{} 0.3 0.{} RG {x} {y} m {} {} {} {} {} {y} c S\n",
                i % 10,
                page % 10,
                x + 10,
                y + 60,
                x + 30,
                y - 30,
                x + 50
            );
        }
        let mut xobject = String::new();
        if page % 4 == 0 {
            let (w, h) = (320usize, 240usize);
            let mut rgb = Vec::with_capacity(w * h * 3);
            for y in 0..h {
                for x in 0..w {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    let noise = (seed >> 27) as usize;
                    rgb.extend(
                        [x * 255 / w, y * 255 / h, (x + y + page) % 256]
                            .map(|c| u8::try_from((c + noise).min(255)).unwrap()),
                    );
                }
            }
            objs.push(stream(
                format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8"),
                &rgb,
            ));
            xobject = format!("/XObject << /I {} 0 R >>", objs.len());
            content += "q 320 0 0 240 146 200 cm /I Do Q\n";
        }
        objs.push(stream(String::new(), content.as_bytes()));
        let contents = objs.len();
        objs.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {contents} 0 R \
                 /Resources << /Font << /F 3 0 R >> {xobject} >> >>"
            )
            .into_bytes(),
        );
        kids.push(format!("{} 0 R", objs.len()));
    }
    objs[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {PAGES} >>",
        kids.join(" ")
    )
    .into_bytes();
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n", i + 1).bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
    for off in offsets {
        out.extend(format!("{off:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .bytes(),
    );
    out
}

/// (private, resident) MiB of this process.
fn memory() -> (f64, f64) {
    let pid = std::process::id();
    let out = if cfg!(windows) {
        let script =
            format!("$p = Get-Process -Id {pid}; \"$($p.PrivateMemorySize64) $($p.WorkingSet64)\"");
        std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
    } else {
        // RssAnon stands in for private bytes.
        let script = format!(
            "awk '/^RssAnon/{{a=$2}} /^VmRSS/{{r=$2}} END {{print a*1024, r*1024}}' /proc/{pid}/status"
        );
        std::process::Command::new("sh")
            .args(["-c", &script])
            .output()
    }
    .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let mut n = text
        .split_whitespace()
        .map(|v| v.parse::<f64>().unwrap() / 1_048_576.0);
    (n.next().unwrap(), n.next().unwrap())
}

fn report(what: &str, app: &TestApp) {
    let (private, resident) = memory();
    let cached = app.state.as_ref().unwrap().pdf.cached_bytes() as f64 / 1_048_576.0;
    println!("{what:<34} private {private:7.1}  resident {resident:7.1}  cached {cached:6.1} MiB");
}

fn spread(what: &str, mut v: Vec<f64>) {
    v.sort_by(f64::total_cmp);
    println!(
        "{what:<34} median {:7.2}  p10 {:7.2}  p90 {:7.2} ms  (n={})",
        v[v.len() / 2],
        v[v.len() / 10],
        v[v.len() * 9 / 10],
        v.len()
    );
}

/// Asks for `pages` at `scale` in turn: each request's time, how many the server drew again, and
/// the PNG bytes.
async fn read(
    app: &mut TestApp,
    url: &str,
    pages: impl Iterator<Item = usize>,
    scale: f64,
) -> (Vec<f64>, u64, usize) {
    let before = app.state.as_ref().unwrap().pdf.renders();
    let (mut ms, mut bytes) = (Vec::new(), 0);
    for n in pages {
        let t = Instant::now();
        let r = app.get(&format!("{url}/{n}?scale={scale}")).await;
        ms.push(t.elapsed().as_secs_f64() * 1e3);
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        bytes += r.body.len();
    }
    let renders = app.state.as_ref().unwrap().pdf.renders() - before;
    (ms, renders, bytes)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "memory and timing report, run with --release --ignored --nocapture"]
async fn long_pdf_memory_and_page_times() {
    let mut app = TestApp::new();
    app.login().await;
    let p = app.project("Perf").await;
    let file = long_pdf();
    println!(
        "{PAGES} pages, file {:.1} MiB, page cache {} MiB",
        file.len() as f64 / 1_048_576.0,
        srv::PAGE_CACHE_BYTES / 1_048_576
    );
    let svc = |app: &TestApp| Arc::clone(app.state.as_ref().unwrap());
    svc(&app).pdf.set_timeout(Duration::from_secs(120));
    report("start", &app);
    let mut req = app.request("POST", &format!("/v1/projects/{p}/pdf"), None);
    *req.body_mut() = Body::from(file.clone());
    req.headers_mut()
        .insert(header::CONTENT_TYPE, "application/pdf".parse().unwrap());
    let r = app.send(req).await;
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    let url = format!(
        "/v1/projects/{p}/pdf/{}/page",
        r.json()["asset"].as_str().unwrap()
    );
    drop(r);
    report("imported", &app);

    // The scales of a screen at 100%, 150% and 200%, and of the thumbnails.
    for scale in [1.0, 1.5, 2.0, 0.25] {
        svc(&app).pdf.free_idle(Duration::ZERO);
        println!("-- scale {scale}");
        report("emptied", &app);
        let (cold, _, bytes) = read(&mut app, &url, 0..PAGES, scale).await;
        report("read every page", &app);
        let png = bytes / PAGES;
        let decoded =
            (612.0 * 4.0 / 3.0 * scale) as usize * (792.0 * 4.0 / 3.0 * scale) as usize * 4;
        println!(
            "PNG {:.0} KiB, decoded {:.0} KiB, {:.1}x; pages held: server {}, app (192 MiB) {}",
            png as f64 / 1024.0,
            decoded as f64 / 1024.0,
            decoded as f64 / png as f64,
            srv::PAGE_CACHE_BYTES / png,
            192 * 1_048_576 / decoded
        );
        spread("first read (draws)", cold);
        // Back over the last pages, as many as the app may have dropped just before.
        let (back, drawn, _) = read(&mut app, &url, (PAGES - 60..PAGES).rev(), scale).await;
        println!("scroll back 60 pages: {drawn} drawn again");
        spread("scroll back", back);
        let (back, drawn, _) = read(&mut app, &url, (0..PAGES).rev(), scale).await;
        println!("scroll back to page 0: {drawn} drawn again");
        spread("scroll back, all", back);
        report("scrolled back", &app);
        for round in 0..3 {
            let (hit, drawn, _) = read(&mut app, &url, std::iter::repeat_n(0, 40), scale).await;
            spread(&format!("one page again #{round} ({drawn} drawn)"), hit);
        }
    }
    let freed = svc(&app).pdf.free_idle(Duration::ZERO);
    println!("-- freed {:.1} MiB", freed as f64 / 1_048_576.0);
    report("after the idle clean-up", &app);

    // Drawing alone, beside the request times above.
    let doc = Arc::new(srv::parse(Arc::new(file)).unwrap());
    let none = PdfService::new(0);
    none.set_timeout(Duration::from_secs(120));
    for scale in [100, 150, 200] {
        for round in 0..3 {
            let mut ms = Vec::new();
            for n in 0..40u32 {
                let t = Instant::now();
                none.render("a", Arc::clone(&doc), n, scale).await.unwrap();
                ms.push(t.elapsed().as_secs_f64() * 1e3);
            }
            spread(&format!("draw only {scale} #{round}"), ms);
        }
    }
}
