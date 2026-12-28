//! Decode the high-resolution copy while the window is still small. Each
//! channel belongs to one animation. Dropping it cancels remaining work.
use super::*;
use std::{
    path::PathBuf,
    sync::{
        atomic::AtomicBool,
        mpsc::{self, Receiver},
    },
};

pub(super) fn snapshot_path(key: isize, pid: u32, rect: R) -> String {
    format!(
        r"{}\{key}_{pid}_{}_{}_{}_{}.png",
        snap_dir(),
        rect.x as i32,
        rect.y as i32,
        rect.w as i32,
        rect.h as i32
    )
}

pub(super) struct Record {
    key: isize,
    pid: u32,
    path: PathBuf,
    rect: R,
    limit: usize,
}

impl Record {
    pub(super) fn lookup(h: HWND, limit: usize, cached: Option<&Snap>) -> Option<Self> {
        Self::resolve(
            h.0 as isize,
            shell::window_pid(h),
            limit,
            cached,
            snap_files,
        )
    }

    fn resolve(
        key: isize,
        pid: u32,
        limit: usize,
        cached: Option<&Snap>,
        files: impl FnOnce(isize) -> Vec<PathBuf>,
    ) -> Option<Self> {
        if pid == 0 {
            return None;
        }
        let parse = |path: PathBuf| {
            let name = path.file_stem()?.to_str()?;
            let mut parts = name.split('_');
            if parts.next()?.parse::<isize>().ok()? != key
                || parts.next()?.parse::<u32>().ok()? != pid
            {
                return None;
            }
            let mut n = || parts.next()?.parse::<i32>().ok();
            let (x, y, w, height) = (n()?, n()?, n()?, n()?);
            if parts.next().is_some()
                || x.unsigned_abs() > 1_000_000
                || y.unsigned_abs() > 1_000_000
                || !(1..=32_768).contains(&w)
                || !(1..=32_768).contains(&height)
            {
                return None;
            }
            let rect = R {
                x: x as f64,
                y: y as f64,
                w: w as f64,
                h: height as f64,
            };
            if rect.blocked() {
                return None;
            }
            Some(Self {
                key,
                pid,
                path,
                rect,
                limit: limit.min(12_000_000),
            })
        };
        if let Some(s) = cached {
            if !s.cold || s.pid != pid || s.rect.blocked() {
                return None;
            }
            // Only a published minimize is cooled in-place. A disk-only
            // contour has no such guarantee (e.g. a legacy filename).
            if s.minimized && !is_contour(&s.img) {
                if !source::proportional(s.img.view(), s.rect) {
                    return None;
                }
                // Reuse all filename validation, but leave even the existence
                // check to the decoder. If removed, the preview stays usable.
                return parse(snapshot_path(key, pid, s.rect).into());
            }
        }
        files(key).into_iter().find_map(parse)
    }

    pub(super) fn preview(&self) -> Snap {
        Snap {
            pid: self.pid,
            img: contour(),
            rect: self.rect,
            cold: true,
            minimized: true,
            at: Instant::now(),
        }
    }

    fn read(&self, current: &dyn Fn() -> bool) -> Option<Decoded> {
        if self.rect.blocked() || shell::window_pid(hwnd_of(self.key)) != self.pid {
            return None;
        }
        let (image, scaled) =
            crate::gfx::read_snapshot(&self.path.to_string_lossy(), 4096, self.limit, current)?;
        source::proportional(image.as_ref(), self.rect).then(|| Decoded {
            key: self.key,
            pid: self.pid,
            img: Arc::new(Frame::from(image)),
            scaled,
        })
    }
}

/// A press on exactly one minimized window may start its existing decoder.
/// The weak key identifies a particular saved frame even if Windows reuses
/// an HWND in the same process. A drag or changed selection drops the job.
pub(super) struct ReadAhead {
    key: isize,
    pid: u32,
    at: Instant,
    preview: std::sync::Weak<Frame>,
    detail: Detail,
}

impl ReadAhead {
    pub(super) fn start(h: HWND, s: &Snap, retire: impl FnOnce() -> Option<Snap>) -> Option<Self> {
        if !s.minimized || !s.cold || is_contour(&s.img) || !unsafe { IsIconic(h) }.as_bool() {
            return None;
        }
        let record = Record::lookup(h, usize::MAX, Some(s))?;
        Some(Self {
            key: record.key,
            pid: record.pid,
            at: Instant::now(),
            preview: Arc::downgrade(&s.img),
            detail: Detail::start(vec![record], retire)?,
        })
    }

    pub(super) fn accept(self, h: HWND, s: &Snap) -> Option<Detail> {
        (self.key == h.0 as isize
            && self.pid == s.pid
            && self.at.elapsed() <= Duration::from_millis(175)
            && self.preview.as_ptr() == Arc::as_ptr(&s.img)
            && s.cold
            && s.minimized
            && !s.rect.blocked()
            && unsafe { IsIconic(h) }.as_bool()
            && source::restorable(s, h))
        .then_some(self.detail)
    }
}

struct Decoded {
    key: isize,
    pid: u32,
    img: Arc<Frame>,
    scaled: bool,
}

pub(super) struct Detail {
    images: Receiver<Decoded>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Detail {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}
static ACTIVE: AtomicU32 = AtomicU32::new(0);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Release);
    }
}

impl Detail {
    pub(super) fn start(jobs: Vec<Record>, retire: impl FnOnce() -> Option<Snap>) -> Option<Self> {
        if jobs.is_empty() {
            return None;
        }
        ACTIVE
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |n| {
                (n < 2).then_some(n + 1)
            })
            .ok()?;
        let permit = Permit;
        // No eviction on a rejected read. An admitted worker releases
        // the old image before WIC allocates storage for its replacement.
        let retired = retire();
        let (tx, rx) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        std::thread::Builder::new()
            .name("restore-detail".into())
            .spawn(move || {
                let _permit = permit;
                drop(retired);
                for record in jobs.into_iter().rev() {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if let Some(decoded) = record.read(&|| !stop.load(Ordering::Acquire)) {
                        if tx.send(decoded).is_err() {
                            break;
                        }
                    }
                }
            })
            .ok()?;
        Some(Self {
            images: rx,
            cancelled,
        })
    }

    pub(super) fn update(&self, items: &mut [Item]) {
        while let Ok(Decoded {
            key,
            pid,
            img,
            scaled,
        }) = self.images.try_recv()
        {
            if shell::window_pid(hwnd_of(key)) != pid {
                continue;
            }
            if let Some(it) = items.iter_mut().find(|it| it.h == key && it.pid == pid) {
                if !it.win.blocked() && source::proportional(img.view(), it.win) {
                    it.cold = scaled;
                    it.img = img;
                }
            }
        }
    }
}

#[test]
fn published_cold_preview_skips_enumeration_and_keeps_bounds() {
    let never = |_: isize| -> Vec<PathBuf> { panic!("unexpected directory enumeration") };
    let mut s = Snap {
        pid: 71,
        cold: true,
        minimized: true,
        img: Arc::new(Frame::from(Pixmap::new(384, 216).unwrap())),
        rect: R {
            x: -2560.,
            y: -75.,
            w: 2560.,
            h: 1440.,
        },
        at: Instant::now(),
    };
    let full = Record::resolve(36, 71, usize::MAX, Some(&s), never).unwrap();
    assert_eq!(
        full.path,
        PathBuf::from(snap_dir()).join("36_71_-2560_-75_2560_1440.png")
    );
    assert_eq!(full.limit, 12_000_000);
    let rear = Record::resolve(36, 71, 64_000, Some(&s), never).unwrap();
    assert_eq!(rear.limit, 64_000);
    assert!(Record::resolve(36, 72, usize::MAX, Some(&s), never).is_none());
    s.rect.x = -1_000_001.;
    assert!(Record::resolve(36, 71, usize::MAX, Some(&s), never).is_none());
    s.rect = R {
        x: 0.,
        y: 0.,
        w: 65_536.,
        h: 36_864.,
    };
    assert!(Record::resolve(36, 71, usize::MAX, Some(&s), never).is_none());
    s.rect = full.rect;
    s.cold = false;
    assert!(Record::resolve(36, 71, usize::MAX, Some(&s), never).is_none());
}

#[test]
fn contour_and_restart_keep_legacy_file_discovery() {
    let legacy = PathBuf::from("00036_71_-010_0_1920_1280.png");
    let files = |_: isize| vec![legacy.clone()];
    let disk = Record::resolve(36, 71, 256_000, None, files).unwrap();
    let contour = disk.preview();
    let found = Record::resolve(36, 71, 256_000, Some(&contour), files).unwrap();
    assert_eq!(found.path, legacy);
    assert_eq!(found.rect.x, -10.);
}

#[test]
#[ignore = "private desktop and synthetic window snapshots"]
fn disk_restore_is_bounded_and_checks_pid() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let h = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("restore-check"),
            WS_POPUP,
            0,
            0,
            100,
            100,
            None,
            None,
            None,
            None,
        )
        .unwrap()
    };
    let key = h.0 as isize;
    let pid = std::process::id();
    std::fs::create_dir_all(snap_dir()).unwrap();
    let make = |p: u32| format!(r"{}\{key}_{p}_-123_12_320_200.png", snap_dir());
    let bytes = vec![255; 320 * 200 * 4];
    assert!(crate::gfx::save_png(&make(pid + 1), 320, 200, &bytes));
    assert!(Record::lookup(h, usize::MAX, None).is_none());
    // The exact file was externally removed after cooling. A reused HWND's
    // other file must never override the cached pixels.
    let cold = Snap {
        pid,
        cold: true,
        minimized: true,
        img: Arc::new(Frame::from(Pixmap::new(160, 100).unwrap())),
        rect: R {
            x: -123.,
            y: 12.,
            w: 320.,
            h: 200.,
        },
        at: Instant::now(),
    };
    let missing = Record::lookup(h, usize::MAX, Some(&cold)).unwrap();
    assert_eq!(missing.path, PathBuf::from(make(pid)));
    let detail = Detail::start(vec![missing], || None).unwrap();
    assert!(matches!(
        detail.images.recv_timeout(Duration::from_secs(2)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    let mut items = [Item {
        h: key,
        pid,
        img: cold.img.clone(),
        cold: true,
        win: cold.rect,
        delay: 0.,
    }];
    detail.update(&mut items);
    assert!(Arc::ptr_eq(&items[0].img, &cold.img));
    let stop = detail.cancelled.clone();
    drop(detail);
    assert!(stop.load(Ordering::Acquire));

    assert!(crate::gfx::save_png(&make(pid), 320, 200, &bytes));
    let record = Record::lookup(h, usize::MAX, Some(&cold)).unwrap();
    let s = record.preview();
    assert_eq!(s.rect.x, -123.);
    let mut items = [Item {
        h: key,
        pid,
        img: s.img,
        cold: true,
        win: s.rect,
        delay: 0.,
    }];
    let detail = Detail::start(vec![record], || None).unwrap();
    let start = Instant::now();
    while is_contour(&items[0].img) && start.elapsed() < Duration::from_secs(2) {
        detail.update(&mut items);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(items[0].img.width(), 320);
    // A press never restores a real client. Only the matching generation
    // can adopt the decoder. Timeouts and cancelled drags drop it.
    assert!(ReadAhead::start(h, &cold, || None).is_none());
    unsafe {
        let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
    }
    let start_read = |s: &Snap| {
        let t = Instant::now();
        loop {
            if let Some(a) = ReadAhead::start(h, s, || None) {
                return a;
            }
            assert!(t.elapsed() < Duration::from_secs(2));
            std::thread::yield_now();
        }
    };
    let mut expired = start_read(&cold);
    expired.at -= Duration::from_millis(176);
    assert!(expired.accept(h, &cold).is_none());
    let replaced = start_read(&cold);
    let mut cold = cold;
    cold.img = Arc::new(Frame::from(cold.img.view().to_owned()));
    assert!(replaced.accept(h, &cold).is_none());
    let pending = start_read(&cold);
    let flag = pending.detail.cancelled.clone();
    drop(pending);
    assert!(flag.load(Ordering::Acquire));
    let saved = start_read(&cold).accept(h, &cold).unwrap();
    let Decoded {
        key: k,
        pid: owner,
        img: frame,
        scaled,
    } = saved.images.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(!scaled);
    assert_eq!(
        (k, owner, frame.width(), frame.height()),
        (key, pid, 320, 200)
    );
    assert!(unsafe { IsIconic(h) }.as_bool());
    let stale = Record::lookup(h, usize::MAX, None).unwrap();
    unsafe {
        DestroyWindow(h).unwrap();
    }
    assert!(stale.read(&|| true).is_none());
    for path in [make(pid), make(pid + 1)] {
        let _ = std::fs::remove_file(path);
    }
}

// Simulate a held button with a read that either finished on mouse-down
// or is still in progress when a restore is interrupted. There is no input,
// foreground activation, capture or decoding of a real application's pixels.
#[cfg(test)]
mod handoff {
    use super::*;

    const RECTANGLE: R = R {
        x: 50.,
        y: 50.,
        w: 800.,
        h: 500.,
    };
    const ICON: R = R {
        x: 330.,
        y: 605.,
        w: 56.,
        h: 56.,
    };

    fn drain_writer() {
        let now = Instant::now();
        while WRITES.lock().unwrap().running {
            assert!(now.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn fixture(loaded: bool, run: impl FnOnce(&mut Genie, HWND, &str, &Arc<Frame>)) {
        let _desk = crate::desktop_tests::Desktop::isolated();
        let h = unsafe {
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("snapshot reversal"),
                WS_POPUP,
                50,
                50,
                800,
                500,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
            h
        };
        let key = h.0 as isize;
        let pid = std::process::id();
        let mut g = Genie::new();
        g.gpu_tried = true;
        let mut full = Pixmap::new(800, 500).unwrap();
        full.fill(tiny_skia::Color::WHITE);
        let full = Arc::new(Frame::from(full));
        let preview = Arc::new(Frame::from(cold_frame(full.view()).unwrap()));
        let path = snapshot_path(key, pid, RECTANGLE);
        std::fs::create_dir_all(snap_dir()).unwrap();
        assert!(crate::gfx::save_png(
            &path,
            full.width(),
            full.height(),
            full.data()
        ));
        let (tx, rx) = mpsc::sync_channel(1);
        if loaded {
            tx.send(Decoded {
                key,
                pid,
                img: full.clone(),
                scaled: false,
            })
            .unwrap();
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        g.read_ahead = Some(ReadAhead {
            key,
            pid,
            at: Instant::now(),
            preview: Arc::downgrade(&preview),
            detail: Detail {
                images: rx,
                cancelled: cancelled.clone(),
            },
        });
        g.snaps.insert(
            key,
            Snap {
                pid,
                rect: RECTANGLE,
                minimized: true,
                cold: true,
                img: preview,
                at: Instant::now(),
            },
        );
        g.restore(h, vec![h], ICON, Pour::Down);
        let a = g.anim.as_mut().unwrap();
        a.done = Then::Nothing;
        run(&mut g, h, &path, &full);
        assert!(cancelled.load(Ordering::Acquire));
        assert!(unsafe { IsIconic(h) }.as_bool());
        g.snaps.clear();
        g.burst_close();
        unsafe {
            DestroyWindow(h).unwrap();
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    #[ignore = "private desktop with synthetic staged restore"]
    fn cancelled_read_does_not_promote_a_thumbnail() {
        fixture(false, |g, h, _, _| {
            g.yield_to_stage();
            let snap = &g.snaps[&(h.0 as isize)];
            assert!(snap.minimized && snap.cold);
            assert!(Record::lookup(h, usize::MAX, Some(snap)).is_some());
        });
    }

    #[test]
    #[ignore = "private desktop with synthetic reversal, test directory only"]
    fn quick_reversal_never_overwrites_the_full_png() {
        fixture(false, |g, h, path, full| {
            assert!(g.reverse_click(&[h]));
            let mut a = g.anim.take().unwrap();
            assert!(a.initial_restore && !a.restore);
            g.arrive(&mut a);
            g.hide_overlay();
            drain_writer();
            let saved = crate::gfx::image_file(path, 4096).unwrap();
            assert_eq!(saved.width(), full.width());
            assert_eq!(saved.data(), full.data());
            assert!(g.snaps[&(h.0 as isize)].cold);
        });
    }

    #[test]
    #[ignore = "private desktop with queued synthetic pixels"]
    fn finished_press_uses_the_full_frame_on_first_submission() {
        fixture(true, |g, _, _, full| {
            assert!(Arc::ptr_eq(&g.anim.as_ref().unwrap().items[0].img, full));
            g.yield_to_stage();
        });
    }

    #[test]
    #[ignore = "private desktop, no real window activation or input"]
    fn retire_a_restore_file_only_when_the_window_is_visible() {
        for shown in [false, true] {
            fixture(false, |g, h, path, _| {
                let mut a = g.anim.take().unwrap();
                g.arrive(&mut a);
                g.anim = Some(a);
                if shown {
                    unsafe {
                        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                    }
                }
                assert_eq!(unsafe { IsIconic(h) }.as_bool(), !shown);
                g.finish_dissolve(None);
                drain_writer();
                assert_eq!(std::path::Path::new(path).is_file(), !shown);
                if shown {
                    unsafe {
                        let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
                    }
                }
            });
        }
    }
}

#[test]
fn an_empty_decode_queue_cannot_retire_a_cached_image() {
    assert!(Detail::start(vec![], || panic!("no admitted worker")).is_none());
}
