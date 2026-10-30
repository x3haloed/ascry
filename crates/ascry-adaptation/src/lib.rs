//! Receiver-side streaming policy independent of transport, codecs, and UI.

use std::time::Duration;

const EVIDENCE_FRAMES: usize = 32;

#[derive(Default)]
struct SampleWindow {
    latency_micros: [u64; EVIDENCE_FRAMES],
    payload_bytes: [u32; EVIDENCE_FRAMES],
    next: usize,
    count: usize,
}

impl SampleWindow {
    fn push(&mut self, latency: Duration, payload_bytes: u32) {
        self.latency_micros[self.next] = u64::try_from(latency.as_micros()).unwrap_or(u64::MAX);
        self.payload_bytes[self.next] = payload_bytes;
        self.next = (self.next + 1) % EVIDENCE_FRAMES;
        self.count = (self.count + 1).min(EVIDENCE_FRAMES);
    }

    fn medians(&self) -> (u64, u32) {
        let mut latency = self.latency_micros;
        let mut payload = self.payload_bytes;
        latency[..self.count].sort_unstable();
        payload[..self.count].sort_unstable();
        (latency[(self.count - 1) / 2], payload[(self.count - 1) / 2])
    }

    fn latency_p95(&self) -> u64 {
        let mut latency = self.latency_micros;
        latency[..self.count].sort_unstable();
        latency[(self.count - 1) * 95 / 100]
    }
}

struct BitrateProbe {
    previous_bitrate_bps: u32,
    baseline_latency_micros: u64,
    baseline_payload_bytes: u32,
    skip_frames: u8,
    samples: SampleWindow,
}

struct CadenceProbe {
    previous_fps: u8,
    recovery: bool,
    baseline_p95_micros: u64,
    skip_frames: u8,
    samples: SampleWindow,
}

/// One completed receiver-paced frame exchange.
#[derive(Clone, Copy, Debug)]
pub struct DeliverySample {
    pub request_to_render: Duration,
    /// Number of bounded frame requests represented by the request age.
    pub request_depth: u8,
    pub payload_bytes: u32,
    pub changed: bool,
}

/// Bounded delivery policy that tests bitrate and cadence reductions before
/// retaining them, then recovers conservatively when delivery improves.
pub struct CadenceController {
    maximum_fps: u8,
    target_fps: u8,
    maximum_bitrate_bps: u32,
    minimum_bitrate_bps: u32,
    target_bitrate_bps: u32,
    slow_changed_samples: u8,
    responsive_samples: u16,
    recovery_samples: u16,
    recent: SampleWindow,
    bitrate_probe: Option<BitrateProbe>,
    bitrate_ineffective: bool,
    cadence_probe: Option<CadenceProbe>,
    adaptation_ineffective: bool,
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
            recovery_samples: 0,
            recent: SampleWindow::default(),
            bitrate_probe: None,
            bitrate_ineffective: false,
            cadence_probe: None,
            adaptation_ineffective: false,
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
        let changed = sample.changed && sample.payload_bytes > 0;
        let severe = sample.changed
            && sample.payload_bytes > 0
            && service_latency > interval.saturating_mul(4).max(Duration::from_millis(500));
        let slow_threshold = interval
            .saturating_add(interval / 2)
            .max(interval.saturating_add(Duration::from_millis(20)));
        let slow = changed && service_latency > slow_threshold;

        if let Some(changed_target) = self.observe_bitrate_probe(sample, service_latency, severe) {
            return changed_target;
        }
        if let Some(changed_target) = self.observe_cadence_probe(sample, service_latency, severe) {
            return changed_target;
        }

        if changed {
            self.recent.push(service_latency, sample.payload_bytes);
        }
        if self.probe_recovery(sample, severe) {
            return true;
        }

        if slow
            && !severe
            && self.target_bitrate_bps > self.minimum_bitrate_bps
            && !self.bitrate_ineffective
            && self.recent.count < EVIDENCE_FRAMES / 2
        {
            self.slow_changed_samples = self.slow_changed_samples.saturating_add(1);
            self.responsive_samples = 0;
            return false;
        }

        if severe || (slow && self.slow_changed_samples >= 1) {
            if self.adaptation_ineffective && !severe {
                self.slow_changed_samples = 0;
                return false;
            }
            let old_fps = self.target_fps;
            let old_bitrate = self.target_bitrate_bps;
            let bitrate_can_fall = self.target_bitrate_bps > self.minimum_bitrate_bps
                && !self.bitrate_ineffective
                && !severe
                && self.recent.count >= EVIDENCE_FRAMES / 2;
            if bitrate_can_fall {
                let (baseline_latency_micros, baseline_payload_bytes) = self.recent.medians();
                self.bitrate_probe = Some(BitrateProbe {
                    previous_bitrate_bps: self.target_bitrate_bps,
                    baseline_latency_micros,
                    baseline_payload_bytes,
                    skip_frames: sample.request_depth,
                    samples: SampleWindow::default(),
                });
                self.target_bitrate_bps =
                    (self.target_bitrate_bps / 2).max(self.minimum_bitrate_bps);
                self.recent = SampleWindow::default();
            }
            if severe || !bitrate_can_fall {
                self.target_fps = (self.target_fps / 2).max(2);
                self.recent = SampleWindow::default();
            }
            self.slow_changed_samples = 0;
            self.responsive_samples = 0;
            return self.target_fps != old_fps || self.target_bitrate_bps != old_bitrate;
        }
        if slow {
            self.slow_changed_samples = self.slow_changed_samples.saturating_add(1);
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

    // A lower ceiling can itself prevent the latency threshold for ordinary
    // recovery from being reached. Periodically test upward using changed-image
    // evidence; never infer headroom from quiet heartbeats or one fast frame.
    fn probe_recovery(&mut self, sample: DeliverySample, severe: bool) -> bool {
        if severe || self.target_fps == self.maximum_fps {
            self.recovery_samples = 0;
            return false;
        }
        if !sample.changed || sample.payload_bytes == 0 {
            return false;
        }
        self.recovery_samples = self.recovery_samples.saturating_add(1);
        if self.recovery_samples < u16::from(self.target_fps).saturating_mul(3).max(32)
            || self.recent.count < EVIDENCE_FRAMES
        {
            return false;
        }
        self.recovery_samples = 0;
        self.cadence_probe = Some(CadenceProbe {
            previous_fps: self.target_fps,
            recovery: true,
            baseline_p95_micros: self.recent.latency_p95(),
            skip_frames: sample.request_depth,
            samples: SampleWindow::default(),
        });
        self.target_fps = self.target_fps.saturating_mul(2).min(self.maximum_fps);
        self.recent = SampleWindow::default();
        true
    }

    fn observe_bitrate_probe(
        &mut self,
        sample: DeliverySample,
        service_latency: Duration,
        severe: bool,
    ) -> Option<bool> {
        let probe = self.bitrate_probe.as_mut()?;
        if severe {
            let previous = probe.previous_bitrate_bps;
            self.bitrate_probe = None;
            self.target_bitrate_bps = previous;
            self.bitrate_ineffective = true;
            self.target_fps = (self.target_fps / 2).max(2);
            self.slow_changed_samples = 0;
            self.responsive_samples = 0;
            self.recent = SampleWindow::default();
            return Some(true);
        }
        if sample.changed && sample.payload_bytes > 0 {
            if probe.skip_frames > 0 {
                probe.skip_frames -= 1;
            } else {
                probe.samples.push(service_latency, sample.payload_bytes);
            }
        }
        if probe.samples.count < EVIDENCE_FRAMES {
            return Some(false);
        }
        let (after_latency, after_payload) = probe.samples.medians();
        let after_p95 = probe.samples.latency_p95();
        let effective = u128::from(after_payload) * 100
            <= u128::from(probe.baseline_payload_bytes) * 85
            && u128::from(after_latency) * 100 <= u128::from(probe.baseline_latency_micros) * 85;
        let previous = probe.previous_bitrate_bps;
        self.bitrate_probe = None;
        self.slow_changed_samples = 0;
        self.responsive_samples = 0;
        if !effective {
            self.target_bitrate_bps = previous;
            self.bitrate_ineffective = true;
            self.cadence_probe = Some(CadenceProbe {
                previous_fps: self.target_fps,
                recovery: false,
                baseline_p95_micros: after_p95,
                skip_frames: sample.request_depth,
                samples: SampleWindow::default(),
            });
            self.target_fps = self.target_fps.saturating_sub(self.target_fps / 4).max(2);
        }
        self.recent = SampleWindow::default();
        Some(!effective)
    }

    fn observe_cadence_probe(
        &mut self,
        sample: DeliverySample,
        service_latency: Duration,
        severe: bool,
    ) -> Option<bool> {
        let probe = self.cadence_probe.as_mut()?;
        if severe {
            let previous = probe.previous_fps;
            let recovery = probe.recovery;
            self.cadence_probe = None;
            self.target_fps = if recovery {
                previous
            } else {
                (self.target_fps / 2).max(2)
            };
            self.recovery_samples = 0;
            return Some(true);
        }
        if sample.changed && sample.payload_bytes > 0 {
            if probe.skip_frames > 0 {
                probe.skip_frames -= 1;
            } else {
                probe.samples.push(service_latency, sample.payload_bytes);
            }
        }
        if probe.samples.count < EVIDENCE_FRAMES {
            return Some(false);
        }
        let improved = if probe.recovery {
            // Retain higher cadence only without a material tail-latency cost.
            probe.samples.latency_p95() <= probe.baseline_p95_micros.saturating_add(5_000)
        } else {
            u128::from(probe.samples.latency_p95()) * 100
                <= u128::from(probe.baseline_p95_micros) * 80
        };
        let previous = probe.previous_fps;
        self.cadence_probe = None;
        self.adaptation_ineffective = true;
        self.slow_changed_samples = 0;
        self.responsive_samples = 0;
        self.recent = SampleWindow::default();
        if !improved {
            self.target_fps = previous;
        }
        Some(!improved)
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
    fn severe_delivery_reduces_cadence_without_destroying_quality() {
        let mut controller = CadenceController::new(30);
        for _ in 0..12 {
            controller.observe(sample(600, true));
        }
        assert!((2..=3).contains(&controller.target_fps()));
        assert_eq!(controller.target_bitrate_bps(), 20_000_000);
    }

    #[test]
    fn one_transient_does_not_reduce_quality_or_cadence() {
        let mut controller = CadenceController::new(30);
        assert!(!controller.observe(sample(150, true)));
        assert_eq!(controller.target_fps(), 30);
        assert_eq!(controller.target_bitrate_bps(), 20_000_000);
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
    fn unresponsive_delivery_avoids_repeated_futile_reductions() {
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
        assert_eq!(controller.target_fps(), 60);
        assert_eq!(controller.target_bitrate_bps(), 20_000_000);
    }

    fn pipelined(milliseconds_per_frame: u64, payload_bytes: u32) -> DeliverySample {
        DeliverySample {
            request_to_render: Duration::from_millis(milliseconds_per_frame * 2),
            request_depth: 2,
            payload_bytes,
            changed: true,
        }
    }

    #[test]
    fn lower_bitrate_is_reverted_when_smaller_frames_do_not_arrive_faster() {
        let mut controller = CadenceController::new(60);
        for _ in 0..20 {
            controller.observe(pipelined(70, 200_000));
        }
        assert_eq!(controller.target_bitrate_bps(), 10_000_000);
        for _ in 0..34 {
            controller.observe(pipelined(70, 80_000));
        }
        assert_eq!(controller.target_bitrate_bps(), 20_000_000);
        assert!(controller.target_fps() < 60);
        for _ in 0..34 {
            controller.observe(pipelined(70, 200_000));
        }
        assert_eq!(controller.target_fps(), 60);
        assert_eq!(controller.target_bitrate_bps(), 20_000_000);
        for _ in 0..100 {
            controller.observe(pipelined(70, 200_000));
        }
        assert_eq!(controller.target_fps(), 60);
    }

    #[test]
    fn lower_bitrate_is_kept_when_it_materially_improves_delivery() {
        let mut controller = CadenceController::new(60);
        for _ in 0..20 {
            controller.observe(pipelined(70, 200_000));
        }
        assert_eq!(controller.target_bitrate_bps(), 10_000_000);
        for _ in 0..34 {
            controller.observe(pipelined(30, 80_000));
        }
        assert_eq!(controller.target_bitrate_bps(), 10_000_000);
        assert_eq!(controller.target_fps(), 60);
    }
    #[test]
    fn recovery_probes_escape_a_reduced_ceiling_without_fast_threshold_samples() {
        let mut controller = CadenceController::new(60);
        controller.observe(pipelined(600, 100_000));
        assert_eq!(controller.target_fps(), 30);
        // The prior reduction did not help: prevent repeating downward probes.
        controller.adaptation_ineffective = true;
        for _ in 0..90 {
            controller.observe(pipelined(70, 100_000));
        }
        assert_eq!(controller.target_fps(), 60);
        for _ in 0..34 {
            controller.observe(pipelined(30, 100_000));
        }
        assert_eq!(controller.target_fps(), 60);
    }

    #[test]
    fn recovery_probe_reverts_a_higher_ceiling_that_worsens_tail_latency() {
        let mut controller = CadenceController::new(60);
        controller.target_fps = 30;
        controller.adaptation_ineffective = true;
        for _ in 0..90 {
            controller.observe(pipelined(70, 100_000));
        }
        assert_eq!(controller.target_fps(), 60);
        for _ in 0..34 {
            controller.observe(pipelined(120, 100_000));
        }
        assert_eq!(controller.target_fps(), 30);
    }

    #[test]
    fn quiet_heartbeats_do_not_start_recovery_probes() {
        let mut controller = CadenceController::new(60);
        controller.target_fps = 30;
        for _ in 0..1000 {
            controller.observe(pipelined(70, 0));
        }
        assert_eq!(controller.target_fps(), 30);
        assert!(controller.cadence_probe.is_none());
    }
}
