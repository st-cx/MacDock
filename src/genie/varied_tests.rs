//! A burst of differently sized clients exercises texture upload, composition
//! resize, early cancellation and idle release together. Uses only generated
//! pixels, never switches desktops, captures the screen or installs hooks.
use super::*;
use crate::desktop_tests::{footprint, Desktop};

fn percentile95(samples: &mut [f64]) -> f64 {
    samples.sort_unstable_by(f64::total_cmp);
    samples[samples.len() * 95 / 100]
}

#[test]
#[ignore = "private desktop, 36 synthetic motion interruptions, no input or capture"]
fn alternating_sizes_keep_only_the_current_gesture() {
    let _desk = Desktop::isolated();
    let mut player = Genie::new();
    player.secs = (0.5, 0.5);
    // Both consecutive equal sizes and jumps across aspect ratios are
    // intentional. A new allocation on every turn forces an actual upload.
    let sizes = [
        (460, 842), (914, 834), (914, 834), (450, 838),
        (1970, 1080), (2048, 1118), (2048, 1118), (450, 838),
        (2466, 1364), (980, 960), (2560, 1400), (2560, 1400),
    ];
    let mut setup = Vec::new();
    let mut draw = Vec::new();
    let mut released = Vec::new();
    let mut peak = 0;
    let mut gpu = 0;
    let mut sample = || { peak = peak.max(footprint().2); };
    for (turn, &(w, h)) in sizes.iter().cycle().take(36).enumerate() {
        let mut img = Pixmap::new(w, h).unwrap();
        for (i, pixel) in img.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *pixel = [i as u8, (i / 71) as u8, (turn * 7) as u8, 255];
        }
        let image = Arc::new(Frame::from(img));
        let win = R {
            x: (2560 - w) as f64 / 2.,
            y: (1400 - h) as f64 / 2.,
            w: w as f64, h: h as f64,
        };
        let icon = R { x: 1120. + (turn % 4) as f64 * 80., y: 1344., w: 72., h: 72. };
        sample();
        let at = Instant::now();
        player.warm_device();
        assert!(player.play(0, image.clone(), win, icon, turn % 2 == 0,
            Then::Nothing, Then::Nothing, Pour::Down));
        setup.push(at.elapsed().as_secs_f64() * 1e3);
        gpu += usize::from(player.gpu.is_some());
        sample();
        for _ in 0..9 {
            let at = Instant::now();
            player.burst_advance(Duration::from_millis(12));
            draw.push(at.elapsed().as_secs_f64() * 1e3);
            sample();
            unsafe { windows::Win32::Graphics::Dwm::DwmFlush().unwrap() };
        }
        let at = Instant::now();
        player.yield_to_stage();
        released.push(at.elapsed().as_secs_f64() * 1e3);
        assert!(!player.busy());
        assert_eq!(Arc::strong_count(&image), 1);
        assert!(!unsafe { IsWindowVisible(player.overlay()) }.as_bool());
    }
    player.last_overlay = Instant::now() - Duration::from_secs(6);
    player.handle(GenieEv::Timer(TIMER_COOL));
    player.handle(GenieEv::Timer(TIMER_WARM));
    assert!(player.gpu.is_none() && player.surface.is_none() && player.warm.is_none());
    player.burst_close();
    assert_eq!((setup.len(), draw.len(), released.len()), (36, 324, 36));
    let first = setup[0];
    let p95 = percentile95(&mut setup);
    println!("Varied GPU={gpu} ticks={} first_ms={first:.3} setup_p50={:.3} setup_p95={p95:.3} draw_p95={:.3} stop_p95={:.3} peak_pws_kib={peak} end_pws_kib={}",
        draw.len(), setup[18], percentile95(&mut draw), percentile95(&mut released), footprint().2);
}
