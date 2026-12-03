//! State and small renderable pieces shared by the views.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gpui_kit::base::h_flex;
use gpui_kit::component::label::Label;
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tag::{Tag, TagVariant};
use gpui_kit::component::{ActiveTheme as _, ColorName, Sizable as _};
use gpui_kit::*;
use smol::process::Child;

/// Async load state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LoadState {
    #[default]
    Idle,
    Loading,
    Loaded,
    Failed(String),
}

/// Launched game processes, keyed by instance directory.
#[derive(Clone, Default)]
pub struct RunRegistry(Arc<Mutex<HashMap<PathBuf, Child>>>);

impl Global for RunRegistry {}

impl RunRegistry {
    pub fn register(&self, instance: PathBuf, child: Child) {
        self.lock().insert(instance, child);
    }

    pub fn is_running(&self, instance: &PathBuf) -> bool {
        let mut running = self.lock();
        running.retain(|_, child| child.try_status().ok().flatten().is_none());
        running.contains_key(instance)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, Child>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Download rate over a sliding window.
#[derive(Debug, Clone, Default)]
pub struct Rate {
    samples: VecDeque<(Instant, u64)>,
}

impl Rate {
    const WINDOW: Duration = Duration::from_secs(3);

    pub fn begin(&mut self, now: Instant) {
        self.samples.clear();
        self.samples.push_back((now, 0));
    }

    /// Bytes per second since the oldest sample still inside the window.
    pub fn record(&mut self, done: u64, now: Instant) -> f64 {
        self.samples.push_back((now, done));
        while self.samples.len() > 2 {
            let Some(&(oldest, _)) = self.samples.front() else {
                break;
            };
            if now.duration_since(oldest) > Self::WINDOW {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        let Some(&(oldest, start)) = self.samples.front() else {
            return 0.;
        };
        let elapsed = now.duration_since(oldest).as_secs_f64();
        if elapsed <= 0. {
            return 0.;
        }
        #[allow(clippy::cast_precision_loss)] // byte counts stay below 2^52
        let bytes = done.saturating_sub(start) as f64;
        bytes / elapsed
    }
}

/// Time still needed at this rate, or `None` when the rate is unusable.
pub fn remaining(total: u64, done: u64, speed: f64) -> Option<Duration> {
    if speed <= 0. || done >= total {
        return None;
    }
    #[allow(clippy::cast_precision_loss)] // byte counts stay below 2^52
    let pending = (total - done) as f64;
    Some(Duration::from_secs_f64(pending / speed))
}

/// A size in binary units.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    #[allow(clippy::cast_precision_loss)] // byte counts stay below 2^52
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// A speed in binary units.
pub fn format_speed(bytes_per_second: f64) -> String {
    const UNITS: [&str; 4] = ["B/s", "KB/s", "MB/s", "GB/s"];
    let mut value = bytes_per_second.max(0.);
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// A remaining time as a short label.
pub fn format_remaining(remaining: Duration) -> String {
    let secs = remaining.as_secs();
    if secs >= 3600 {
        format!("{}h {}m left", secs / 3600, secs % 3600 / 60)
    } else if secs >= 60 {
        format!("{}m {}s left", secs / 60, secs % 60)
    } else {
        format!("{secs}s left")
    }
}

/// Bumped whenever a managed runtime is installed or removed, so views that
/// keep a Java list know to detect again.
#[derive(Debug, Clone, Copy, Default)]
pub struct JavaRevision(u32);

impl Global for JavaRevision {}

impl JavaRevision {
    pub fn get(self) -> u32 {
        self.0
    }

    pub fn bump(&mut self) {
        self.0 = self.0.wrapping_add(1);
    }
}

/// A metadata tag for a list row: a soft pill, never a control.
///
/// The hue is the caller's: a field keeps one colour across rows, while a
/// status tag takes the colour of the status it reports. Text colour and line
/// height are set here because a label would otherwise paint its own.
pub fn tag(label: impl Into<SharedString>, color: ColorName, cx: &App) -> Tag {
    let text: SharedString = label.into();
    let foreground = if cx.theme().is_dark() {
        color.scale(300)
    } else {
        color.scale(600)
    };
    Tag::new()
        .xsmall()
        .rounded_full()
        .with_variant(TagVariant::Color(color))
        .child(
            Label::new(text.clone())
                // The text is the id, so two tags in a row must differ.
                .id(text)
                .line_height(relative(1.25))
                .text_color(foreground),
        )
}

/// A spinner and the work it names.
///
/// Failures use a plain label: a spinner that outlives its task reads as a
/// hang.
pub fn working(label: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    let color = cx.theme().muted_foreground;
    h_flex()
        .gap_1p5()
        .child(Spinner::new().xsmall().color(color))
        .child(Label::new(label.into()).text_xs().text_color(color))
}

/// Select item with a display label separate from its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectItem {
    pub value: String,
    pub display: String,
}

impl SelectItem {
    pub fn new(value: impl Into<String>, display: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            display: display.into(),
        }
    }
}

impl SearchableListItem for SelectItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.display.clone().into()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

#[cfg(test)]
mod tests {
    use super::{Rate, format_remaining, format_size, format_speed, remaining};

    #[test]
    fn the_rate_averages_over_the_window() {
        let mut rate = Rate::default();
        let start = std::time::Instant::now();
        rate.begin(start);
        // 1 MB over one second.
        let speed = rate.record(1024 * 1024, start + std::time::Duration::from_secs(1));
        assert!((speed - 1024. * 1024.).abs() < 1., "got {speed}");
    }

    #[test]
    fn the_rate_starts_at_zero_and_ignores_a_stalled_clock() {
        let mut rate = Rate::default();
        let start = std::time::Instant::now();
        rate.begin(start);
        assert!(rate.record(0, start) < 1.);
    }

    #[test]
    fn remaining_needs_a_known_rate() {
        assert!(remaining(100, 0, 0.).is_none());
        assert!(remaining(100, 100, 10.).is_none(), "already finished");
        let eta = remaining(100, 40, 10.).expect("a rate gives an estimate");
        assert_eq!(eta.as_secs(), 6);
    }

    #[test]
    fn sizes_speeds_and_times_read_as_short_labels() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(103 * 1024 * 1024), "103.0 MB");
        assert_eq!(format_speed(512.), "512 B/s");
        assert_eq!(format_speed(1536.), "1.5 KB/s");
        assert_eq!(format_speed(5. * 1024. * 1024.), "5.0 MB/s");
        assert_eq!(
            format_remaining(std::time::Duration::from_secs(45)),
            "45s left"
        );
        assert_eq!(
            format_remaining(std::time::Duration::from_secs(125)),
            "2m 5s left"
        );
        assert_eq!(
            format_remaining(std::time::Duration::from_secs(3730)),
            "1h 2m left"
        );
    }
}
