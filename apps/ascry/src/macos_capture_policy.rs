//! macOS-specific freshness and static-quality policy. Linux/Windows are untuned.
//! Decisions use monotonic elapsed time so the policy can be tested without sleeps.
use std::time::Duration;

const STATIC_REFINEMENT_DELAY: Duration = Duration::from_millis(150);
const STATIC_REFINEMENT_FRAMES: u8 = 2;

#[derive(Default)]
pub(super) struct CapturePolicy {
    last_generation: Option<u64>,
    last_change: Duration,
    refinement_remaining: u8,
}
impl CapturePolicy {
    pub fn wait_budget(&self, now: Duration) -> Option<(u64, Duration)> {
        let generation = self.last_generation?;
        let budget = if self.refinement_remaining > 0 {
            STATIC_REFINEMENT_DELAY.saturating_sub(now.saturating_sub(self.last_change))
        } else {
            Duration::from_millis(200)
        };
        Some((generation, budget))
    }

    /// Encode each new surface promptly. Only refine once content has settled,
    /// otherwise a 24 Hz animation would waste encodes between its new images.
    pub fn should_encode(&mut self, generation: u64, now: Duration) -> bool {
        if self.last_generation != Some(generation) {
            self.last_generation = Some(generation);
            self.last_change = now;
            self.refinement_remaining = STATIC_REFINEMENT_FRAMES;
            return true;
        }
        if self.refinement_remaining > 0
            && now.saturating_sub(self.last_change) >= STATIC_REFINEMENT_DELAY
        {
            self.refinement_remaining -= 1;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waiting_preserves_refinement_deadline_and_bounds_idle_heartbeat() {
        let mut policy = CapturePolicy::default();
        assert!(policy.wait_budget(Duration::ZERO).is_none());
        assert!(policy.should_encode(9, Duration::ZERO));
        assert_eq!(
            policy.wait_budget(Duration::from_millis(100)),
            Some((9, Duration::from_millis(50)))
        );
        assert!(policy.should_encode(9, Duration::from_millis(150)));
        assert_eq!(
            policy.wait_budget(Duration::from_millis(151)),
            Some((9, Duration::ZERO))
        );
        assert!(policy.should_encode(9, Duration::from_millis(167)));
        assert_eq!(
            policy.wait_budget(Duration::from_millis(168)),
            Some((9, Duration::from_millis(200)))
        );
    }

    #[test]
    fn static_image_refines_after_settling_then_stays_quiet() {
        let mut policy = CapturePolicy::default();
        assert!(policy.should_encode(1, Duration::ZERO));
        for ms in [16, 32, 64, 149] {
            assert!(!policy.should_encode(1, Duration::from_millis(ms)));
        }
        assert!(policy.should_encode(1, Duration::from_millis(150)));
        assert!(policy.should_encode(1, Duration::from_millis(167)));
        for ms in [184, 500, 5000] {
            assert!(!policy.should_encode(1, Duration::from_millis(ms)));
        }
        // A new host-originated image must wake immediately after a long idle.
        assert!(policy.should_encode(2, Duration::from_millis(5001)));
    }
    #[test]
    fn lower_cadence_motion_does_not_trigger_duplicate_refinement() {
        let mut policy = CapturePolicy::default();
        for generation in 1..=100 {
            let now = Duration::from_micros(generation * 41_667);
            assert!(policy.should_encode(generation, now));
            assert!(!policy.should_encode(generation, now + Duration::from_millis(16)));
            assert!(!policy.should_encode(generation, now + Duration::from_millis(32)));
        }
    }
}
