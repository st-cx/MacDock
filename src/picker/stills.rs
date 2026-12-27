//! Decode only minimized windows on the current page. A page replacement
//! drops the receiver, aborting any remaining work after the current image.
//! A single worker is allowed, even during rapid page changes.
use super::*;
use std::sync::{
    mpsc::{sync_channel, Receiver, TryRecvError},
    Arc,
};

static BUSY: AtomicBool = AtomicBool::new(false);
struct Worker;
impl Drop for Worker {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

struct ResultImage {
    raw: isize,
    pid: u32,
    image: Pixmap,
}
struct RequestBatch {
    receiver: Receiver<ResultImage>,
    cancelled: Arc<AtomicBool>,
}
impl Drop for RequestBatch {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(super) struct Stills {
    pending: bool,
    images: Option<RequestBatch>,
    labels: [Option<Pixmap>; 2],
}
impl Stills {
    pub(super) fn invalidate(&mut self) {
        self.images = None;
        self.pending = true;
    }
    pub(super) fn update(&mut self, cells: &mut [Cell], lay: Layout, s: f32) -> bool {
        if self.pending {
            let missing = |c: &&Cell| c.iconic && c.thumb.is_none() && c.still.is_none() && c.pid != 0;
            if !cells.iter().any(|c| missing(&c)) {
                self.pending = false;
                return false;
            }
            if BUSY
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                return false;
            }
            let guard = Worker;
            let jobs: Vec<_> = cells.iter().filter(missing).map(|c| (c.hwnd, c.pid)).collect();
            let (_, _, w, h) = lay.thumb;
            let edge = (w.max(h) as u32).saturating_mul(2);
            let (tx, receiver) = sync_channel(2);
            let cancelled = Arc::new(AtomicBool::new(false));
            let stop = cancelled.clone();
            self.pending = false;
            self.images = Some(RequestBatch { receiver, cancelled });
            let _ = std::thread::Builder::new()
                .name("picker-pictures".into())
                .spawn(move || {
                    let _guard = guard;
                    for (raw, pid) in jobs {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        let Some(pic) = crate::genie::minimized_picture(hwnd_of(raw), pid, edge) else {
                            continue;
                        };
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        let Some(image) = still_for(pic, w as u32, h as u32, 5. * s) else {
                            continue;
                        };
                        if tx.send(ResultImage { raw, pid, image }).is_err() {
                            break;
                        }
                    }
                });
        }
        let Some(batch) = &self.images else { return false };
        let mut changed = false;
        loop {
            match batch.receiver.try_recv() {
                Ok(pic) => {
                    let Some(c) = cells
                        .iter_mut()
                        .find(|c| c.hwnd == pic.raw && c.pid == pic.pid && c.iconic)
                    else {
                        continue;
                    };
                    let h = hwnd_of(c.hwnd);
                    if crate::shell::window_pid(h) == c.pid && unsafe { IsIconic(h).as_bool() } {
                        c.still = Some(pic.image);
                        changed = true;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.images = None;
                    break;
                }
            }
        }
        changed
    }
    pub(super) fn prepare(&mut self, c: &mut Cell, s: f32) {
        c.grouped = c.iconic && crate::stage::marked_for_switch(hwnd_of(c.hwnd), c.pid);
        if !c.iconic {
            return;
        }
        let label = &mut self.labels[c.grouped as usize];
        if label.is_none() {
            let text = if c.grouped {
                "In another group"
            } else {
                "Minimized"
            };
            *label = gfx::smooth_text(
                crate::i18n::t(text),
                Font {
                    face: gfx::ui_face(),
                    px: (10.5 * s).round() as i32,
                    weight: 600,
                },
            );
        }
    }
    pub(super) fn badge(&self, pm: &mut PixmapMut, c: &Cell, rect: (f32, f32, f32, f32), s: f32, fade: f32) {
        if !c.iconic {
            return;
        }
        let Some(text) = &self.labels[c.grouped as usize] else {
            return;
        };
        let (x, y, w, h) = rect;
        let tw = text.width() as f32;
        let th = text.height() as f32;
        let ratio = ((w - 14. * s) / tw).min(1.);
        if ratio < 0.63 {
            return;
        }
        let (bw, bh) = (tw * ratio + 12. * s, th * ratio + 5. * s);
        let (bx, by) = (x + (w - bw) / 2., y + h - bh - 3. * s);
        let Some(r) = gfx::rrect(bx, by, bw, bh, bh / 2.) else {
            return;
        };
        pm.fill_path(
            &r,
            &paint_rgba(22, 28, 40, (198. * fade) as u8),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        let place = Transform::from_row(
            ratio,
            0.,
            0.,
            ratio,
            (bx + 6. * s).round(),
            (by + 2.5 * s).round(),
        );
        let ink = PixmapPaint {
            quality: FilterQuality::Bilinear,
            opacity: fade,
            ..Default::default()
        };
        pm.draw_pixmap(0, 0, text.as_ref(), &ink, place, None);
    }
}
