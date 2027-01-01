//! Loading the server's images into the view's cache: PDF pages and the pictures of documents.

use super::*;
use crate::image_cache::LoadError;
use gpui_kit::{Image, ImageFormat, RenderImage};

/// Off the UI thread: the file as GPUI's pixels, and what they cost.
fn decode(
    format: ImageFormat,
    bytes: Vec<u8>,
    svg: gpui_kit::SvgRenderer,
) -> Result<(Arc<RenderImage>, usize), LoadError> {
    let image = Image::from_bytes(format, bytes)
        .to_image_data(svg)
        .map_err(|e| LoadError {
            missing: false,
            message: format!("unreadable image: {e}"),
        })?;
    let size = image.size(0);
    let cost = size.width.0.max(0) as usize * size.height.0.max(0) as usize * 4;
    Ok((image, cost))
}

impl NotebooksView {
    /// Starts the loads this frame asked for.
    pub(super) fn load_images(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else {
            return;
        };
        for (key, path) in self.pdf.cache.start() {
            let call = Arc::clone(&api);
            let Some(job) = api.spawn_future(async move { call.fetch_bytes(&path).await }) else {
                continue;
            };
            let svg = cx.svg_renderer();
            cx.spawn(async move |this, cx| {
                let failed = |missing, message| LoadError { missing, message };
                let result = match job.await {
                    Ok(Ok(bytes)) => {
                        cx.background_executor()
                            .spawn(async move { decode(pictures::format_of(&bytes), bytes, svg) })
                            .await
                    }
                    Ok(Err(f)) => Err(failed(f.status == Some(404), f.message)),
                    Err(e) => Err(failed(false, e.to_string())),
                };
                let _ = this.update(cx, |view, cx| {
                    for old in view.pdf.cache.finish(&key, result) {
                        cx.drop_image(old, None);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }
}
