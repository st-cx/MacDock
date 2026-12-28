//! Compare the normal GPU renderer and CPU fallback with synthetic content.
//! Both variants are called with the same single-window image and wall clock.
//! No start(), no hooks, no system animation changes, no screen readbacks.
use super::*;

fn stats(v: &mut [u128]) -> (u128, u128, u128) {
    v.sort_unstable();
    (v[v.len() / 2], v[v.len() * 95 / 100], *v.last().unwrap())
}

#[test]
#[ignore = "private desktop only, requires DWM"]
fn compare_genie_native_motion() {
    let _desktop = crate::desktop_tests::Desktop::isolated();
    let mut tile = Pixmap::new(1680, 960).unwrap();
    for (i, p) in tile.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let b = (i % 199) as u8;
        p.copy_from_slice(&[b, (i / 1680) as u8, 255 - b, 255]);
    }
    let tile = Arc::new(Frame::from(tile));
    let win = R {
        x: 90.,
        y: 44.,
        w: 1680.,
        h: 960.,
    };
    let icon = R {
        x: 825.,
        y: 1008.,
        w: 68.,
        h: 68.,
    };
    let cpu = std::env::var("MD_BENCH_CPU").as_deref() == Ok("1");
    let mut player = Genie::new();
    player.gpu_tried = cpu;
    for turn in 0..10 {
        let restore = turn % 2 == 1;
        let mut cost = Vec::with_capacity(300);
        let mut intervals = Vec::with_capacity(300);
        let mut waiting = 0;
        let mut first = 0;
        let begin = Instant::now();
        assert!(player.play(
            0,
            tile.clone(),
            win,
            icon,
            restore,
            Then::Nothing,
            Then::Nothing,
            Pour::Down
        ));
        let setup = begin.elapsed().as_micros();
        let gpu = player.gpu.is_some();
        assert_ne!(cpu, gpu);
        let mut last = begin;
        let mut reached = false;
        while player.busy() {
            assert!(begin.elapsed().as_secs() < 12);
            let now = Instant::now();
            player.frame();
            let submit = now.elapsed().as_micros();
            if !reached {
                if let Some(anim) = &player.anim {
                    if anim.head.time > 0. {
                        if first == 0 {
                            first = begin.elapsed().as_micros();
                        }
                    } else {
                        waiting += 1;
                    }
                    if !cost.is_empty() {
                        intervals.push((now - last).as_micros());
                    }
                    cost.push(submit);
                    reached = anim.finished.is_some();
                    last = now;
                }
            }
            unsafe {
                windows::Win32::Graphics::Dwm::DwmFlush().unwrap();
            }
        }
        assert!(first > 0 && intervals.len() >= 4);
        let (p50, p95, peak) = stats(&mut intervals);
        let (ms, tail, worst) = stats(&mut cost);
        println!(
            "MDGESTURE {turn} {} {setup} {first} {waiting} {} {p50} {p95} {peak} {ms} {tail} {worst}",
            gpu as u8,
            cost.len()
        );
        assert!(!unsafe { IsWindowVisible(player.overlay()) }.as_bool());
    }
    player.reset_overlay();
    unsafe {
        DestroyWindow(player.hwnd).unwrap();
    }
}
