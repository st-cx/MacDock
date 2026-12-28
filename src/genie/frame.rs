//! Immutable BGRA storage shared by the animation, preview and PNG writer.
//! A foreground grab can own its original DIB. Small images and decoded
//! snapshots continue to use ordinary Pixmaps, with no GDI lifetime cost.
use super::{IntSize, Pixmap, Surface};
use crate::gfx::CapturedDib;
use std::sync::atomic::{AtomicUsize, Ordering};
use tiny_skia::PixmapRef;

const MIN_BYTES: usize = 1 << 20;
const MAX_DETACHED: usize = 6;
static DETACHED: AtomicUsize = AtomicUsize::new(0);

struct Lease;
impl Lease {
    fn take() -> Option<Self> {
        DETACHED
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < MAX_DETACHED).then_some(n + 1)
            })
            .ok()
            .map(|_| Self)
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        DETACHED.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Frozen {
    bitmap: CapturedDib,
    _lease: Lease,
}

// SAFETY: the only constructor flushes GDI on the producer, writes alpha
// under exclusive access, deselects the bitmap and destroys its DC before
// sharing it. No handle or mutable view escapes. Readers only borrow the
// immutable bytes. Drop releases the bitmap after the last borrow and
// before returning the lease. Other uses of CapturedDib remain Send-only.
unsafe impl Sync for Frozen {}

enum Storage {
    Heap(Pixmap),
    Native(Frozen),
}

pub(crate) struct Frame {
    size: (u32, u32),
    storage: Storage,
}

impl From<Pixmap> for Frame {
    fn from(img: Pixmap) -> Self {
        Self {
            size: (img.width(), img.height()),
            storage: Storage::Heap(img),
        }
    }
}

impl Frame {
    pub(crate) fn width(&self) -> u32 {
        self.size.0
    }
    pub(crate) fn height(&self) -> u32 {
        self.size.1
    }
    pub(crate) fn data(&self) -> &[u8] {
        match &self.storage {
            Storage::Heap(img) => img.data(),
            Storage::Native(img) => img.bitmap.bytes(),
        }
    }

    pub(crate) fn view(&self) -> PixmapRef<'_> {
        // Both constructors validate the immutable tightly packed extent.
        PixmapRef::from_bytes(self.data(), self.width(), self.height())
            .expect("validated BGRA frame")
    }

    pub(crate) fn captured(surface: Surface) -> Option<Self> {
        let size = IntSize::from_wh(surface.w, surface.h)?;
        let len = (size.width() as usize)
            .checked_mul(size.height() as usize)?
            .checked_mul(4)?;
        if len != surface.byte_len() {
            return None;
        }
        let lease = if len >= MIN_BYTES {
            Lease::take()
        } else {
            None
        };
        let Some(lease) = lease else {
            return super::copy_surface(surface).map(Self::from);
        };
        // Only foreground screen grabs are opaque. Stage captures keep
        // their alpha. The producer flushes GDI before the exclusive edit.
        let bitmap = surface.finish_capture(|bytes| {
            for pixel in bytes.as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
        })?;
        Some(Self {
            size: (size.width(), size.height()),
            storage: Storage::Native(Frozen {
                bitmap,
                _lease: lease,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_tests::{footprint, resource_test};
    use std::{sync::Arc, time::Instant};

    fn gdi() -> u32 {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetGuiResources(h: isize, kind: u32) -> u32;
        }
        unsafe { GetGuiResources(-1, 0) }
    }

    fn board(w: u32, h: u32, seed: u8) -> Surface {
        let mut surface = Surface::new(w, h).unwrap();
        for (i, p) in surface
            .bytes()
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .enumerate()
        {
            *p = [i as u8, (i / w as usize) as u8, seed, (i / 73) as u8];
        }
        surface
    }

    #[test]
    #[ignore = "isolated GDI counts, synthetic pixels and a temporary test PNG only"]
    fn sealed_frame_is_shared_without_a_copy_and_released_on_the_last_reader() {
        resource_test("genie::frame::tests::sealed_frame_is_shared_without_a_copy_and_released_on_the_last_reader", || {
            let small = Frame::captured(board(95, 63, 77)).unwrap();
            assert!(matches!(small.storage, Storage::Heap(_)));
            let mut wrong = board(700,590,14);
            wrong.h += 1;
            assert!(Frame::captured(wrong).is_none());
            let first = gdi();
            let mut dib = board(913, 621, 109);
            let original = dib.bytes().as_ptr() as usize;
            let expected = crate::genie::opaque_copy(dib.bytes());
            let frame = Arc::new(Frame::captured(dib).unwrap());
            assert_eq!(original, frame.data().as_ptr() as usize);
            assert_eq!(frame.data(), expected);
            let weak = Arc::downgrade(&frame);
            let mut other = Vec::new();
            for n in 1..MAX_DETACHED {
                let f = Frame::captured(board(640,480,n as u8)).unwrap();
                assert!(matches!(f.storage,Storage::Native(_)));
                other.push(f);
            }
            let fallback = Frame::captured(board(640,480,17)).unwrap();
            assert!(matches!(fallback.storage,Storage::Heap(_)));
            assert_eq!(fallback.data()[..4],[0,0,17,255]);
            assert_eq!(DETACHED.load(Ordering::Relaxed),MAX_DETACHED);
            drop(other);
            assert_eq!(DETACHED.load(Ordering::Relaxed),1);
            assert_eq!(gdi(), first+1);
            let reader = frame.clone();
            let path = std::env::temp_dir().join(format!("macdock-frame-{}.png",std::process::id()));
            assert!(!path.exists());
            let name = path.to_str().unwrap().to_owned();
            let (go,wait) = std::sync::mpsc::channel();
            let run = std::thread::spawn(move || {
                assert_eq!(reader.data().as_ptr() as usize, original);
                assert!(!crate::gfx::write_snapshot(&name,reader.view(),&||false));
                assert!(crate::gfx::write_snapshot(&name,reader.view(),&||true));
                let (decoded, scaled) = crate::gfx::read_snapshot(&name,4096,usize::MAX,&||true).unwrap();
                assert!(!scaled && decoded.data() == reader.data());
                wait.recv().unwrap();
                assert_eq!(reader.data(),expected);
                drop(reader);
            });
            let fallback=crate::genie::cold_frame(frame.view()).unwrap();
            assert!(fallback.width() <= 384);
            drop(frame);
            assert_eq!(weak.strong_count(),1);
            go.send(()).unwrap();
            run.join().unwrap();
            assert!(weak.upgrade().is_none());
            assert_eq!(DETACHED.load(Ordering::Relaxed),0);
            assert!(gdi()<=first+2);
            std::fs::remove_file(path).unwrap();
        });
    }

    #[test]
    #[ignore = "QHD foreground capture conversion benchmark, no screen access"]
    fn qhd_foreground_storage() {
        resource_test("genie::frame::tests::qhd_foreground_storage", || {
            let copy = std::env::var_os("MACDOCK_TEST_HEAP_FRAME").is_some();
            const W: u32 = 2560;
            const H: u32 = 1440;
            let bytes = (W * H * 4) as usize;
            let mut times = Vec::new();
            let mut high = (0, 0, 0);
            let mut drops = Vec::new();
            let mut peak = 0;
            drop(Surface::new(64, 64).unwrap());
            let start_gdi = gdi();
            for n in 0..20 {
                let mut dib = Surface::new(W, H).unwrap();
                dib.bytes().fill(n);
                let identity = dib.bytes().as_ptr();
                let start = Instant::now();
                let frame = if copy {
                    Frame::from(super::super::copy_surface(dib).unwrap())
                } else {
                    Frame::captured(dib).unwrap()
                };
                let us = start.elapsed().as_secs_f64() * 1e6;
                let shared = identity == frame.data().as_ptr();
                assert_ne!(shared, copy);
                peak = peak.max(bytes + if shared { 0 } else { frame.data().len() });
                assert_eq!(frame.data().len(), bytes);
                let (ws, commit, private) = footprint();
                high = (high.0.max(ws), high.1.max(commit), high.2.max(private));
                assert!(frame
                    .data()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| *p == [n, n, n, 255]));
                let retire = Instant::now();
                drop(frame);
                let close = retire.elapsed().as_secs_f64() * 1e6;
                if n >= 4 {
                    times.push(us);
                    drops.push(close);
                }
            }
            times.sort_by(f64::total_cmp);
            drops.sort_by(f64::total_cmp);
            let end_gdi = gdi();
            assert_eq!(DETACHED.load(Ordering::Relaxed), 0);
            assert!(end_gdi <= start_gdi + 2);
            println!("QHD foreground copy={copy} bytes={peak} convert_us={:.1}/{:.1} release_us={:.1}/{:.1} ws_commit_private_kib={high:?} gdi={start_gdi}/{end_gdi}",times[8],times[15],drops[8],drops[15]);
        });
    }
}
