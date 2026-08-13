//! Receiver-side streaming policy independent of transport, codecs, and UI.

use std::time::Duration;

/// One completed receiver-paced frame exchange.
#[derive(Clone, Copy, Debug)]
pub struct DeliverySample {
    pub request_to_render: Duration,
    /// Number of bounded frame requests represented by the request age.
    pub request_depth: u8,
    pub payload_bytes: u32,
    pub changed: bool,
}

/// Bounded multiplicative-decrease/additive-recovery delivery policy.
pub struct CadenceController {
    maximum_fps: u8,
    target_fps: u8,
    maximum_bitrate_bps: u32,
    minimum_bitrate_bps: u32,
    target_bitrate_bps: u32,
    slow_changed_samples: u8,
    responsive_samples: u16,
}

impl CadenceController {
    /// Creates a controller with `2..=maximum_fps` and 0.5–20 Mbit/s bounds.
    ///
    /// # Panics
    ///
    /// Panics when the maximum is outside `2..=240`.
    #[must_use]
    pub fn new(maximum_fps: u8) -> Self {
        Self::with_bitrate(maximum_fps, 20_000_000, 500_000)
    }

    /// Creates a cadence and bitrate controller with explicit video bounds.
    ///
    /// # Panics
    ///
    /// Panics when cadence or bitrate bounds are invalid.
    #[must_use]
    pub fn with_bitrate(
        maximum_fps: u8,
        maximum_bitrate_bps: u32,
        minimum_bitrate_bps: u32,
    ) -> Self {
        assert!((2..=240).contains(&maximum_fps));
        assert!(minimum_bitrate_bps > 0 && minimum_bitrate_bps <= maximum_bitrate_bps);
        Self {
            maximum_fps,
            target_fps: maximum_fps,
            maximum_bitrate_bps,
            minimum_bitrate_bps,
            target_bitrate_bps: maximum_bitrate_bps,
            slow_changed_samples: 0,
            responsive_samples: 0,
        }
    }

    #[must_use]
    pub const fn target_fps(&self) -> u8 {
        self.target_fps
    }

    #[must_use]
    pub const fn target_bitrate_bps(&self) -> u32 {
        self.target_bitrate_bps
    }

    /// Incorporates delivery evidence and returns whether the target changed.
    pub fn observe(&mut self, sample: DeliverySample) -> bool {
        let interval = Duration::from_secs_f64(1.0 / f64::from(self.target_fps));
        let service_latency = sample.request_to_render / u32::from(sample.request_depth.max(1));
        let severe = sample.changed
            && sample.payload_bytes > 0
            && service_latency > interval.saturating_mul(4).max(Duration::from_millis(500));
        let slow_threshold = interval
            .saturating_add(interval / 2)
            .max(interval.saturating_add(Duration::from_millis(20)));
        let slow = sample.changed && sample.payload_bytes > 0 && service_latency > slow_threshold;

        if severe || (slow && self.slow_changed_samples >= 1) {
            let old_fps = self.target_fps;
            let old_bitrate = self.target_bitrate_bps;
            let bitrate_can_fall = self.target_bitrate_bps > self.minimum_bitrate_bps;
            if bitrate_can_fall {
                self.target_bitrate_bps =
                    (self.target_bitrate_bps / 2).max(self.minimum_bitrate_bps);
            }
            if severe || !bitrate_can_fall {
                self.target_fps = (self.target_fps / 2).max(2);
            }
            self.slow_changed_samples = 0;
            self.responsive_samples = 0;
            return self.target_fps != old_fps || self.target_bitrate_bps != old_bitrate;
        }
        if slow {
            self.slow_changed_samples += 1;
            self.responsive_samples = 0;
            return false;
        }

        self.slow_changed_samples = 0;
        let responsive = service_latency
            <= interval
                .saturating_add(interval / 4)
                .saturating_add(Duration::from_millis(5));
        if responsive
            && (self.target_fps < self.maximum_fps
                || self.target_bitrate_bps < self.maximum_bitrate_bps)
        {
            self.responsive_samples = self.responsive_samples.saturating_add(1);
            let recovery_samples = u16::from(self.target_fps).saturating_mul(3);
            if self.responsive_samples >= recovery_samples {
                self.responsive_samples = 0;
                if self.target_bitrate_bps < self.maximum_bitrate_bps {
                    self.target_bitrate_bps = self
                        .target_bitrate_bps
                        .saturating_add(500_000)
                        .min(self.maximum_bitrate_bps);
                } else {
                    self.target_fps = self.target_fps.saturating_add(1).min(self.maximum_fps);
                }
                return true;
            }
        } else {
            self.responsive_samples = 0;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{CadenceController, DeliverySample};

    fn sample(milliseconds: u64, changed: bool) -> DeliverySample {
        DeliverySample {
            request_to_render: Duration::from_millis(milliseconds),
            request_depth: 1,
            payload_bytes: u32::from(changed) * 1_000_000,
            changed,
        }
    }

    #[test]
    fn sustained_slow_motion_reduces_cadence_but_never_below_minimum() {
        let mut controller = CadenceController::new(30);
        for _ in 0..10 {
            controller.observe(sample(600, true));
        }
        assert_eq!(controller.target_fps(), 3);
        assert_eq!(controller.target_bitrate_bps(), 500_000);
        for _ in 0..10 {
            controller.observe(sample(2_001, true));
        }
        assert_eq!(controller.target_fps(), 2);
        assert_eq!(controller.target_bitrate_bps(), 500_000);
    }

    #[test]
    fn one_transient_does_not_reduce_and_responsive_delivery_recovers_slowly() {
        let mut controller = CadenceController::new(30);
        assert!(!controller.observe(sample(150, true)));
        assert_eq!(controller.target_fps(), 30);
        controller.observe(sample(600, true));
        controller.observe(sample(600, true));
        assert_eq!(controller.target_fps(), 7);
        assert_eq!(controller.target_bitrate_bps(), 5_000_000);
        for _ in 0..21 {
            controller.observe(sample(50, false));
        }
        assert_eq!(controller.target_fps(), 7);
        assert_eq!(controller.target_bitrate_bps(), 5_500_000);
    }

    #[test]
    fn bounded_request_age_is_normalized_to_per_frame_service_latency() {
        let mut controller = CadenceController::new(60);
        let pipelined = DeliverySample {
            request_to_render: Duration::from_millis(40),
            request_depth: 2,
            payload_bytes: 1_000_000,
            changed: true,
        };
        assert!(!controller.observe(pipelined));
        assert!(!controller.observe(pipelined));
        assert_eq!(controller.target_fps(), 60);
    }

    #[test]
    fn smooth_constrained_delivery_stabilizes_relative_to_target() {
        let mut controller = CadenceController::new(60);
        let constrained = DeliverySample {
            request_to_render: Duration::from_millis(170),
            request_depth: 2,
            payload_bytes: 100_000,
            changed: true,
        };
        for _ in 0..200 {
            controller.observe(constrained);
        }
        assert_eq!(controller.target_fps(), 15);
        assert_eq!(controller.target_bitrate_bps(), 2_500_000);
    }
}
