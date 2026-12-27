//! Reproduce the motion-clock table without a display, GPU, or external crates.
//! Build with rustc --edition=2021 scripts/replay-genie-clock.rs
//! Prints CSV to stdout. This measures simulated time, not rendering speed.
#[allow(dead_code)]
#[path = "../src/genie/timeline.rs"]
mod timeline;

fn elapsed_ms(hz: f64, intervals: [f64; 2]) -> f64 {
    let mut head = timeline::Playhead::new();
    head.frame = 1. / hz;
    let mut time = 0.;
    for dt in intervals.into_iter().cycle().take(400) {
        let old = head.time;
        time += dt;
        let done = head.present(time, 0.5);
        let advance = head.time - old;
        assert!(advance >= 0. && advance <= dt.min(0.040) + 1e-8);
        if done {
            assert_eq!(head.time, 0.5);
            return time * 1000.;
        }
    }
    panic!("Motion did not finish at {hz} Hz with intervals {intervals:?}");
}

fn main() {
    println!("refresh_hz,interval_a_ms,interval_b_ms,elapsed_ms");
    for hz in [60., 120., 144., 165., 240., 300.] {
        for sample in [
            [1. / hz; 2],
            [0.025; 2],
            [0.0167, 0.0333],
            [0.004, 0.025],
            [0.035; 2],
        ] {
            let ms = elapsed_ms(hz, sample);
            println!(
                "{hz:.0},{:.6},{:.6},{ms:.3}",
                sample[0] * 1000.,
                sample[1] * 1000.
            );
        }
    }
}
