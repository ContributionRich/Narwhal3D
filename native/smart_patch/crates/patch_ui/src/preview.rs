//! Preview rendering and texture upload.
//!
//! Rendering runs on its own latest-only worker thread so neither the solve
//! nor the software rasteriser can block the UI thread.  Headless tests can
//! run it inline instead.

use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};

use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use patch_core::render::{render_result, PreviewImage, RenderOptions};
use patch_core::spec::PatchResult;

/// A rendered frame tagged with the controller revision it belongs to.
pub struct PreviewResponse {
    pub revision: u64,
    pub image: PreviewImage,
}

struct PreviewRequest {
    revision: u64,
    result: PatchResult,
    options: RenderOptions,
}

/// Latest-only background renderer.
pub struct PreviewWorker {
    tx: Sender<PreviewRequest>,
    rx: Receiver<PreviewResponse>,
    latest: u64,
    pending: bool,
    done: u64,
}

impl PreviewWorker {
    pub fn spawn() -> Self {
        let (tx, req_rx) = channel::<PreviewRequest>();
        let (resp_tx, rx) = channel::<PreviewResponse>();
        std::thread::Builder::new()
            .name("smart-patch-preview".into())
            .spawn(move || {
                let mut newest: Option<PreviewRequest> = None;
                loop {
                    if newest.is_none() {
                        match req_rx.recv() {
                            Ok(r) => newest = Some(r),
                            Err(_) => break,
                        }
                    }
                    while let Ok(r) = req_rx.try_recv() {
                        newest = Some(r);
                    }
                    let Some(req) = newest.take() else { continue };
                    let image = render_result(&req.result, &req.options);
                    if resp_tx
                        .send(PreviewResponse {
                            revision: req.revision,
                            image,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok();
        Self {
            tx,
            rx,
            latest: 0,
            pending: false,
            done: 0,
        }
    }

    pub fn submit(&mut self, revision: u64, result: PatchResult, options: RenderOptions) {
        self.latest = revision;
        self.pending = true;
        let _ = self.tx.send(PreviewRequest {
            revision,
            result,
            options,
        });
    }

    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn latest(&self) -> u64 {
        self.latest
    }

    pub fn try_latest(&mut self) -> Option<PreviewResponse> {
        loop {
            match self.rx.try_recv() {
                Ok(r) => {
                    self.done = r.revision;
                    if r.revision == self.latest {
                        self.pending = false;
                        return Some(r);
                    }
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => return None,
            }
        }
    }
}

/// Uploaded preview texture plus bookkeeping.
#[derive(Default)]
pub struct PreviewCache {
    pub texture: Option<TextureHandle>,
    pub image: Option<PreviewImage>,
    pub shown_revision: u64,
    pub render_ms: f64,
}

impl PreviewCache {
    pub fn upload(&mut self, ctx: &Context, resp: PreviewResponse) {
        let w = resp.image.width;
        let h = resp.image.height;
        let color = ColorImage::from_rgba_unmultiplied([w, h], &resp.image.rgba);
        self.texture = Some(ctx.load_texture("patch-preview", color, TextureOptions::LINEAR));
        self.image = Some(resp.image);
        self.shown_revision = resp.revision;
    }

    pub fn texture_id(&self) -> Option<egui::TextureId> {
        self.texture.as_ref().map(|t| t.id())
    }

    pub fn size(&self) -> [usize; 2] {
        self.image
            .as_ref()
            .map(|i| [i.width, i.height])
            .unwrap_or([480, 360])
    }
}
