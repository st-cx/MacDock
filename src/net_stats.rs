//! One bounded, demand-driven sampler for the menu bar, Wi-Fi panel and widgets.
//! No network request is made by the sampler. Totals are physical adapter
//! counters since the adapters last reset, never a billing estimate.
use crate::widget_data::{adapters, speed, Counters};
use std::{
    sync::{
        mpsc::{sync_channel, SyncSender},
        Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub speed: Option<[u64; 2]>,
    pub bytes: Option<[u64; 2]>,
}
#[derive(Default)]
struct Cache {
    last: Option<Instant>,
    sample: Sample,
    pending: bool,
}
static CACHE: std::sync::LazyLock<Mutex<Cache>> = std::sync::LazyLock::new(Default::default);
static PIPE: OnceLock<SyncSender<()>> = OnceLock::new();

fn summarize(before: Option<&(Instant, Counters)>, now: Instant, rows: &Counters) -> Sample {
    if rows.is_empty() {
        return Sample::default();
    }
    let mut bytes = [0u64; 2];
    for &(rx, tx) in rows.values() {
        bytes[0] = bytes[0].saturating_add(rx);
        bytes[1] = bytes[1].saturating_add(tx);
    }
    Sample {
        speed: before.and_then(|(at, prev)| speed(prev, rows, now.duration_since(*at).as_secs_f64())),
        bytes: Some(bytes),
    }
}

pub fn sample(fast: bool) -> Sample {
    let period = Duration::from_millis(if fast { 800 } else { 3800 });
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if !cache.pending && cache.last.is_none_or(|t| t.elapsed() >= period) {
        let pipe = PIPE.get_or_init(|| {
            let (tx, rx) = sync_channel(1);
            let _ = std::thread::Builder::new()
                .name("network-counters".into())
                .spawn(move || {
                    let mut before = None;
                    while rx.recv().is_ok() {
                        let next = adapters().unwrap_or_default();
                        let now = Instant::now();
                        let sample = summarize(before.as_ref(), now, &next);
                        before = Some((now, next));
                        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
                        cache.sample = sample;
                        cache.last = Some(now);
                        cache.pending = false;
                        drop(cache);
                        crate::widget_data::notify();
                    }
                });
            tx
        });
        cache.pending = pipe.try_send(()).is_ok();
    }
    cache.sample
}

pub fn bytes(n: u64) -> String {
    let mut v = n as f64;
    let mut unit = 0usize;
    let units = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    while v >= 1024. && unit + 1 < units.len() {
        v /= 1024.;
        unit += 1;
    }
    if unit == 0 || v >= 100. {
        format!("{v:.0} {}", units[unit])
    } else {
        format!("{v:.1} {}", units[unit])
    }
}

pub fn rates(sample: Sample) -> [String; 2] {
    let Some([rx, tx]) = sample.speed else {
        return ["↓ —".into(), "↑ —".into()];
    };
    [format!("↓ {}/s", bytes(rx)), format!("↑ {}/s", bytes(tx))]
}

pub fn local_ip() -> Option<String> {
    use windows::Networking::Connectivity::NetworkInformation;
    let primary = NetworkInformation::GetInternetConnectionProfile()
        .ok()
        .and_then(|p| p.NetworkAdapter().ok())
        .and_then(|a| a.NetworkAdapterId().ok());
    let mut addresses = Vec::new();
    for h in NetworkInformation::GetHostNames().ok()? {
        let Ok(info) = h.IPInformation() else { continue };
        let id = info.NetworkAdapter().ok().and_then(|a| a.NetworkAdapterId().ok());
        let Some(ip) = h
            .CanonicalName()
            .ok()
            .and_then(|s| s.to_string().parse::<std::net::IpAddr>().ok())
        else {
            continue;
        };
        if !ip.is_loopback() && !ip.is_unspecified() {
            addresses.push((primary != id, ip.is_ipv6(), ip));
        }
    }
    addresses.sort();
    addresses.first().map(|a| a.2.to_string())
}

// Called only by an explicit user click. No persistent storage, no startup lookup.
pub fn public_ip() -> Option<String> {
    let (status, bytes) = crate::http::get_bytes("api64.ipify.org", "/", "Accept: text/plain\r\n", 128).ok()?;
    if status != 200 {
        return None;
    }
    std::str::from_utf8(&bytes)
        .ok()?
        .trim()
        .parse::<std::net::IpAddr>()
        .ok()
        .map(|ip| ip.to_string())
}

#[test]
fn throughput_is_measured_across_matching_adapters() {
    let now = Instant::now();
    let a = windows::core::GUID::from_u128(1);
    let b = windows::core::GUID::from_u128(2);
    let before = (now, Counters::from([(a, (10, 100))]));
    let next = Counters::from([(a, (2058, 0)), (b, (1024, 1024))]);
    let sample = summarize(Some(&before), now + Duration::from_secs(2), &next);
    assert_eq!(sample.speed, Some([1024, 0]));
    assert_eq!(sample.bytes, Some([3082, 1024]));
    assert_eq!(rates(sample), ["↓ 1.0 KB/s", "↑ 0 B/s"]);
    assert_eq!(summarize(None, now, &Counters::new()), Sample::default());
}
