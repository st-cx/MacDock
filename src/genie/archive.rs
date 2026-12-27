//! Decode the high-resolution copy while the window is still small. Each
//! channel belongs to one animation. Dropping it cancels remaining work.
use super::*;
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
};

pub(super) struct Record {
    key: isize,
    pid: u32,
    path: PathBuf,
    rect: R,
    limit: usize,
}

impl Record {
    pub(super) fn lookup(h: HWND, limit: usize) -> Option<Self> {
        let key = h.0 as isize;
        let pid = shell::window_pid(h);
        if pid == 0 {
            return None;
        }
        snap_files(key).into_iter().find_map(|path| {
            let name = path.file_stem()?.to_str()?;
            let mut parts = name.split('_');
            if parts.next()?.parse::<isize>().ok()? != key || parts.next()?.parse::<u32>().ok()? != pid {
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
        })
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

    fn read(&self) -> Option<Arc<Pixmap>> {
        if self.rect.blocked() || shell::window_pid(hwnd_of(self.key)) != self.pid {
            return None;
        }
        crate::gfx::bounded_image_file(&self.path.to_string_lossy(), 4096, self.limit)
            .filter(|image| source::proportional(image, self.rect))
            .map(Arc::new)
    }
}

pub(super) struct Detail(Receiver<(isize, u32, Arc<Pixmap>)>);
static ACTIVE: AtomicU32 = AtomicU32::new(0);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Release);
    }
}

impl Detail {
    pub(super) fn start(jobs: Vec<Record>) -> Option<Self> {
        if jobs.is_empty() {
            return None;
        }
        ACTIVE
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |n| (n < 2).then_some(n + 1))
            .ok()?;
        let permit = Permit;
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("restore-detail".into())
            .spawn(move || {
                let _permit = permit;
                for record in jobs.into_iter().rev() {
                    if let Some(img) = record.read() {
                        if tx.send((record.key, record.pid, img)).is_err() {
                            break;
                        }
                    }
                }
            })
            .ok()?;
        Some(Self(rx))
    }

    pub(super) fn update(&self, items: &mut [Item]) {
        while let Ok((key, pid, img)) = self.0.try_recv() {
            if shell::window_pid(hwnd_of(key)) != pid {
                continue;
            }
            if let Some(it) = items.iter_mut().find(|it| it.h == key && it.pid == pid) {
                if !it.win.blocked() && source::proportional(&img, it.win) {
                    it.img = img;
                }
            }
        }
    }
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
    assert!(Record::lookup(h, usize::MAX).is_none());
    assert!(crate::gfx::save_png(&make(pid), 320, 200, &bytes));
    let record = Record::lookup(h, usize::MAX).unwrap();
    let s = record.preview();
    assert_eq!(s.rect.x, -123.);
    let mut items = [Item {
        h: key,
        pid,
        img: s.img,
        win: s.rect,
        delay: 0.,
    }];
    let detail = Detail::start(vec![record]).unwrap();
    let start = Instant::now();
    while is_contour(&items[0].img) && start.elapsed() < Duration::from_secs(2) {
        detail.update(&mut items);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(items[0].img.width(), 320);
    let stale = Record::lookup(h, usize::MAX).unwrap();
    unsafe {
        DestroyWindow(h).unwrap();
    }
    assert!(stale.read().is_none());
    for path in [make(pid), make(pid + 1)] {
        let _ = std::fs::remove_file(path);
    }
}
