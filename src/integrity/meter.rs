use std::time::Duration;

use super::Progress;

#[derive(Default)]
pub struct SpeedMeter {
    last_sample: Duration,
    last_hashed: u64,
    bytes_per_second: Option<f64>,
}

impl SpeedMeter {
    pub fn status(&mut self, elapsed: Duration, progress: Progress, total: u64) -> String {
        if progress.processed == total {
            return "Refreshing cleanup list…".into();
        }
        let interval = elapsed - self.last_sample;
        if interval >= Duration::from_secs(1) {
            let rate = (progress.hashed - self.last_hashed) as f64 / interval.as_secs_f64();
            // Smooth short bursts from the drive cache without averaging over
            // the entire check. Don't predict a finish time during a stall.
            self.bytes_per_second = (rate > 0.).then(|| {
                self.bytes_per_second
                    .map_or(rate, |old| old * 0.7 + rate * 0.3)
            });
            self.last_sample = elapsed;
            self.last_hashed = progress.hashed;
        }
        let Some(rate) = self.bytes_per_second else {
            return "Checking file integrity…".into();
        };
        let seconds = ((total - progress.processed) as f64 / rate).ceil() as u64;
        format!(
            "{:.1} MB/s   •   ETA {:02}:{:02}:{:02}",
            rate / 1_000_000.,
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipped_bytes_reduce_remaining_work_but_not_measured_read_time() {
        let mut meter = SpeedMeter::default();
        let progress = Progress {
            pieces: 1,
            hashed: 150_000_000,
            processed: 300_000_000,
        };
        let total = 9_600_000_000;
        assert_eq!(
            meter.status(Duration::from_secs(1), progress, total),
            "150.0 MB/s   •   ETA 00:01:02"
        );
        assert!(
            !meter
                .status(Duration::from_secs(2), progress, total)
                .contains("ETA")
        );
    }
}
