// Reuse the original strip mesh and stagger order. Only the playhead changes direction.
pub(super) struct Playhead {
    pub(super) time: f64,
    pub(super) last: f64,
    pub(super) speed: f64,
    pub(super) frame: f64,
    pub(super) backwards: bool,
    handoff: Option<Handoff>,
}

impl Playhead {
    pub(super) fn new() -> Self {
        Self {
            time: 0.0,
            last: 0.0,
            speed: 1.0,
            frame: 1.0 / 60.0,
            backwards: false,
            handoff: None,
        }
    }

    pub(super) fn present(&mut self, elapsed: f64, end: f64) -> bool {
        // Drop only the excess of a late refresh, never repay it as a second jump.
        let observed = elapsed.max(self.last);
        let interval = observed - self.last;
        // A single stalled frame must not raise its own travel limit.
        if (0.002..=0.035).contains(&interval) && interval <= self.frame * 2.5 {
            self.frame += (interval - self.frame) * 0.18;
        }
        let cap = (self.frame * 2.5).clamp(0.009, 0.040);
        let arrived = self.advance(observed.min(self.last + cap), end);
        self.last = observed;
        arrived
    }

    pub(super) fn advance(&mut self, elapsed: f64, end: f64) -> bool {
        let dt = (elapsed - self.last).max(0.0);
        self.last = self.last.max(elapsed);
        if let Some(transition) = &mut self.handoff {
            if transition.backwards == self.backwards {
                let (position, velocity, done) = transition.sample(dt);
                self.time = position.clamp(0., end);
                self.speed = velocity;
                if done {
                    self.handoff = None;
                }
                return done;
            }
            self.handoff = None;
        }
        let dir = if self.backwards { -1.0 } else { 1.0 };
        // Integrate a short exponential velocity transition exactly, independent of frame rate.
        let tau = 0.020;
        let change = (self.speed - dir) * (1.0 - (-dt / tau).exp());
        self.time = (self.time + dir * dt + tau * change).clamp(0.0, end);
        self.speed -= change;
        if self.backwards {
            self.time <= 0.0
        } else {
            self.time >= end
        }
    }
}

/// Another window has asked for the single overlay. Complete this gesture
/// without a position jump or starting a new timer on each repeat. Same-window
/// reversals continue to use the normal velocity integrator.
struct Handoff {
    from: f64,
    velocity: f64,
    to: f64,
    duration: f64,
    elapsed: f64,
    backwards: bool,
}

impl Playhead {
    pub(super) fn finish_soon(&mut self, end: f64) {
        let to = if self.backwards { 0. } else { end };
        let left = (to - self.time).abs();
        if self.handoff.is_some() || left <= 0.095 {
            return;
        }
        self.handoff = Some(Handoff {
            from: self.time,
            velocity: self.speed,
            to,
            elapsed: 0.,
            backwards: self.backwards,
            duration: (left * 0.30).clamp(0.085, 0.128),
        });
    }

    pub(super) fn reverse(&mut self) {
        self.handoff = None;
        self.backwards = !self.backwards;
        // A handoff may be travelling much faster than a normal gesture.
        // Bound the residual overshoot when the user changes their mind.
        self.speed = self.speed.clamp(-1.6, 1.6);
    }
}

impl Handoff {
    fn sample(&mut self, dt: f64) -> (f64, f64, bool) {
        self.elapsed += dt;
        let t = (self.elapsed / self.duration).clamp(0., 1.);
        if t >= 1. {
            return (self.to, 0., true);
        }
        let delta = self.to - self.from;
        let pos =
            self.from + delta * t * t * (3. - 2. * t) + self.velocity * self.duration * t * (1. - t).powi(2);
        let speed = delta / self.duration * 6. * t * (1. - t) + self.velocity * (1. - t) * (1. - 3. * t);
        (pos, speed, false)
    }
}

#[test]
fn cross_window_burst_has_a_bounded_handoff_in_both_directions() {
    for hz in [60, 90, 120, 144, 165, 240, 360] {
        for backwards in [false, true] {
            for end in [0.25, 0.5, 1.4] {
                let mut h = Playhead::new();
                h.backwards = backwards;
                h.speed = if backwards { -1. } else { 1. };
                h.time = end * 0.5;
                let before = (h.time, h.speed);
                h.finish_soon(end);
                assert!(!h.present(0., end));
                assert_eq!(before, (h.time, h.speed));
                let mut finished = false;
                for i in 1..hz {
                    let old = h.time;
                    h.finish_soon(end); // repeated requests cannot extend the deadline
                    let now = i as f64 / hz as f64;
                    let done = h.present(now, end);
                    assert!((0.0..=end).contains(&h.time));
                    assert!(if backwards { h.time <= old } else { h.time >= old });
                    if done {
                        assert!(now <= 0.128 + 1. / hz as f64);
                        finished = true;
                        break;
                    }
                }
                assert!(finished);
                assert_eq!(h.time, if backwards { 0. } else { end });
            }
        }
    }
}
#[test]
fn reverse_mid_handoff_keeps_the_visible_position_and_cancels_the_old_goal() {
    let mut h = Playhead::new();
    h.advance(0.12, 0.6);
    h.finish_soon(0.6);
    for i in 1..=10 {
        h.present(0.12 + i as f64 * 0.005, 0.6);
    }
    let t = h.time;
    h.reverse();
    h.present(h.last, 0.6);
    assert_eq!(h.time, t);
    for _ in 0..180 {
        if h.present(h.last + 0.005, 0.6) {
            break;
        }
    }
    assert_eq!(h.time, 0.);
}
