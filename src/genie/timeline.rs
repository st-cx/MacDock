// Reuse the original strip mesh and stagger order. Only the playhead changes direction.
pub(super) struct Playhead {
    pub(super) time: f64,
    pub(super) last: f64,
    pub(super) speed: f64,
    pub(super) frame: f64,
    recent: [f64; 2],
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
            recent: [0.; 2],
            backwards: false,
            handoff: None,
        }
    }

    pub(super) fn present(&mut self, elapsed: f64, end: f64) -> bool {
        // Drop only the excess of a late refresh, never repay it as a second jump.
        let observed = elapsed.max(self.last);
        let interval = observed - self.last;
        // The physical refresh period is a starting hint. A busy compositor
        // can consistently deliver only every third or fourth refresh. If
        // every one of those intervals is rejected, a 240 Hz display may
        // turn a half-second restore into a second of slow motion.
        // Require two late deliveries in three samples. A single hitch
        // never raises its own limit and its lost time is never repaid.
        if interval >= 0.002 {
            let credible = if interval <= 0.080 {
                interval.min(0.040)
            } else {
                0.
            };
            let prior = self.recent[0].max(self.recent[1]);
            self.recent = [self.recent[1], credible];
            if credible > 0. {
                if interval <= self.frame * 2.5 {
                    self.frame += (interval - self.frame) * 0.18;
                } else if prior > self.frame * 2.5 {
                    self.frame += (credible.min(prior) - self.frame) * 0.4;
                }
            }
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
        let pos = self.from
            + delta * t * t * (3. - 2. * t)
            + self.velocity * self.duration * t * (1. - t).powi(2);
        let speed =
            delta / self.duration * 6. * t * (1. - t) + self.velocity * (1. - t) * (1. - 3. * t);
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
                    assert!(if backwards {
                        h.time <= old
                    } else {
                        h.time >= old
                    });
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

#[test]
fn sustained_late_refreshes_do_not_stretch_a_restore() {
    for hz in [120., 144., 165., 240., 300.] {
        for pattern in [
            [0.025, 0.025],
            [0.0167, 0.0333],
            [0.004, 0.025],
            [0.035, 0.035],
        ] {
            for backwards in [true, false] {
                let mut h = Playhead::new();
                h.frame = 1. / hz;
                h.backwards = backwards;
                h.time = if backwards { 0.5 } else { 0. };
                h.speed = if backwards { -1. } else { 1. };
                let mut now = 0.;
                for step in 0..180 {
                    let dt = pattern[step % 2];
                    now += dt;
                    let was = h.time;
                    let done = h.present(now, 0.5);
                    let travel = (h.time - was).abs();
                    assert!(travel <= dt.min(0.040) + 1e-8);
                    if done {
                        break;
                    }
                }
                assert!(
                    (0.4999..0.59).contains(&now),
                    "{hz} Hz {pattern:?} took {now} s"
                );
                assert_eq!(h.time, if backwards { 0. } else { 0.5 });
            }
        }
    }
}

#[test]
fn a_single_late_composition_is_bounded_even_after_a_long_pause() {
    let mut h = Playhead::new();
    h.frame = 1. / 240.;
    for _ in 0..4 {
        h.present(h.last + 1. / 240., 0.5);
    }
    let normal = h.frame;
    for elapsed in [0.035, 0.5, 2.] {
        let was = h.time;
        h.present(h.last + elapsed, 0.5);
        assert!(h.time - was <= normal * 2.5 + 1e-8);
        let after = h.time;
        h.present(h.last + normal, 0.5);
        assert!((h.time - after - normal).abs() < 1e-8);
    }
}
