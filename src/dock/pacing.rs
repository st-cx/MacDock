// Benchmarks for the combined Dock and Genie frame budget on a private desktop.
use super::*;
use crate::frame_clock::FrameClock;
use crate::genie::Genie;
use std::sync::Arc;

fn pump() {
    let mut msg = MSG::default();
    unsafe {
        for _ in 0..128 {
            if !PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {break;}
            DispatchMessageW(&msg);
        }
    }
    crate::EVENTS.take();
}

fn sample(values: &mut [u128]) -> (u128,u128,u128) {
    values.sort_unstable();
    let n=values.len();
    (values[n/2],values[n*95/100],values[n-1])
}

/// Compare waiting after a frame vs overlapping the *same* compositor
/// wait with drawing. Exercise the actual glass, scaling and D3D paths.
/// This never sends input, takes a screenshot or touches other windows.
#[test]
#[ignore = "private desktop; native frame cadence on synthetic content"]
fn combined_native_frames() {
    with_dock_window(|hwnd| {
        let mut d=opening_dock(hwnd,1.25);
        let center=(d.win_w/2., d.win_h-d.bottom_gap()-18.);
        let mut g=Genie::new();
        g.secs=(0.5,0.5);
        let mut tile=Pixmap::new(1680,960).unwrap();
        for (i,p) in tile.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *p=[(i%199) as u8,(i/1680) as u8,195,255];
        }
        let tile=Arc::new(crate::genie::Frame::from(tile));
        let mut clock=FrameClock::new();
        d.handle(DockEv::EdgeArrival);
        let mut reveal=Vec::new();
        for i in 0..32 {
            let start=Instant::now();
            if i==6 {
                d.backdrop.as_ref().unwrap().publish_test_rows(status_row);
                d.handle(DockEv::BackdropReady);
            }
            let cursor=if i<14 {(center.0,d.win_h-0.8)}else{center};
            opening_step(&mut d,cursor);
            reveal.push(start.elapsed().as_micros());
        }
        let first=reveal[0];
        println!("REVEAL first={first} us (median,95%,max)={:?}",sample(&mut reveal));
        for (i,overlap) in [false,true,false,false,true,true,false,false,true].into_iter().enumerate() {
            let mut gaps=Vec::new();
            let mut plate=Vec::new();
            let mut paint=Vec::new();
            let restore = i%2==0;
            let start=Instant::now();
            let gpu=g.burst_play(&tile,restore);
            let setup=start.elapsed().as_micros();
            let mut last=None;
            while g.busy() {
                pump();
                assert!(start.elapsed()<Duration::from_secs(8));
                if !clock.ready(true){continue;}
                let now=Instant::now();
                let t=now.duration_since(start).as_secs_f64();
                let pos=(center.0+(t*9.).sin()*285.,center.1);
                POINTER.set(Some(pos));
                d.wake();
                if overlap {clock.submitted(0.);}
                d.frame();
                let middle=Instant::now();
                g.frame();
                let end=Instant::now();
                if !overlap {clock.submitted(0.);}
                if let Some(previous)=last {
                    gaps.push(now.duration_since(previous).as_micros());
                }
                last=Some(now);
                plate.push(middle.duration_since(now).as_micros());
                paint.push(end.duration_since(middle).as_micros());
            }
            assert!(!gaps.is_empty());
            println!("MDCOMBINED {i} {} {} {} {setup} {} gap {:?} dock {:?} genie {:?}",overlap as u8,restore as u8,gpu as u8,gaps.len(),sample(&mut gaps),sample(&mut plate),sample(&mut paint));
        }
        g.burst_close();
    });
}
