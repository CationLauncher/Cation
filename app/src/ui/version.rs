//! How a Minecraft version is classified, and how its tag reads.
//!
//! Both the version list and the game instance picker tag a row with the kind of
//! version it stands for, so the rule lives here rather than inside a view.

use gpui_kit::component::ColorName;
use jiff::Timestamp;

/// Version kind, refined from the manifest `type` where that is too coarse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionKind {
    Release,
    Snapshot,
    /// Pre-release or release candidate; the manifest calls these snapshots.
    Prerelease,
    /// Joke update; the manifest calls these snapshots too.
    AprilFools,
    OldBeta,
    OldAlpha,
}

impl VersionKind {
    /// Classifies a version from the id it is known by, its declared manifest
    /// type and its release date.
    ///
    /// The manifest labels every pre-release and joke update `snapshot`, so the
    /// id and release date are what separate them. A version with no release
    /// date still reads by its id; only the date rule needs one.
    pub fn classify(id: &str, kind: &str, released: Option<&Timestamp>) -> Self {
        match kind {
            "release" => Self::Release,
            "old_beta" => Self::OldBeta,
            "old_alpha" => Self::OldAlpha,
            _ if is_joke_id(id) || released.is_some_and(fell_on_april_first) => Self::AprilFools,
            _ if is_prerelease(id) || is_bare_version(id) => Self::Prerelease,
            _ => Self::Snapshot,
        }
    }

    /// The tag's text.
    pub fn label(self) -> &'static str {
        match self {
            Self::Release => "Release",
            Self::Snapshot => "Snapshot",
            Self::Prerelease => "Pre-release",
            Self::AprilFools => "April Fools",
            Self::OldBeta => "Old Beta",
            Self::OldAlpha => "Old Alpha",
        }
    }

    /// The tag's hue. Only the two legacy kinds share one, both being history.
    pub fn color(self) -> ColorName {
        match self {
            Self::Release => ColorName::Green,
            Self::Snapshot => ColorName::Amber,
            Self::Prerelease => ColorName::Blue,
            Self::AprilFools => ColorName::Fuchsia,
            Self::OldBeta | Self::OldAlpha => ColorName::Gray,
        }
    }
}

/// The types the manifest defines. A document naming anything else describes a
/// version this launcher has no kind for.
const MANIFEST_TYPES: [&str; 4] = ["release", "snapshot", "old_beta", "old_alpha"];

/// The kind a local instance's version document names, or `None` when it names
/// no type of its own.
///
/// A document that names no `type` the manifest uses is not guessed at: a row
/// without a tag says "this is something the manifest does not describe", which
/// is the truth for an instance someone assembled by hand.
pub fn kind_of(id: &str, kind: &str, released: Option<&Timestamp>) -> Option<VersionKind> {
    MANIFEST_TYPES
        .contains(&kind)
        .then(|| VersionKind::classify(id, kind, released))
}

/// Joke updates the date rule misses. `1.RV-Pre1` is the only one: Mojang
/// released it on March 31, 2016, a day early.
const JOKE_IDS: &[&str] = &["1.rv-pre1"];

/// Time zone the joke updates are dated in, that of Mojang's Stockholm studio.
const PUBLISHER_TZ: &str = "Europe/Stockholm";

/// Whether an id names a joke update outright, whatever its date says.
fn is_joke_id(id: &str) -> bool {
    JOKE_IDS.contains(&id.to_lowercase().as_str())
}

/// Whether a release came out on April 1 in the publisher's time zone.
///
/// Only snapshots are asked, since a real release can share the date.
fn fell_on_april_first(released: &Timestamp) -> bool {
    // Unreadable zone data is not worth failing a version classification over:
    // every joke update is well clear of the date boundary in UTC.
    match released.in_tz(PUBLISHER_TZ) {
        Ok(local) => local.month() == 4 && local.day() == 1,
        Err(_) => released.strftime("%m-%d").to_string() == "04-01",
    }
}

/// Whether an id is a bare `x.y[.z]` number with no suffix.
///
/// A snapshot-shaped entry that spells nothing but a version number is a build
/// of that release: `1.6` came three days before `1.6.1`. Real snapshots carry
/// a week or a `-snapshot-N` suffix, so they never look like this.
fn is_bare_version(id: &str) -> bool {
    id.split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        && id.contains('.')
}

/// Whether an id names a pre-release or release candidate.
///
/// Three shapes exist: `1.21.11-rc3`, `26.4-pre-2`, and the space-separated
/// `1.14.2 Pre-Release 4`. Each is a `pre`/`rc` marker carrying one number,
/// either attached or as the next token once the id is split on punctuation.
fn is_prerelease(id: &str) -> bool {
    let lowered = id.to_lowercase();
    let tokens: Vec<&str> = lowered
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    tokens.iter().enumerate().any(|(ix, token)| {
        // `rc3` and `pre4` carry the number directly.
        for marker in ["pre", "rc"] {
            if let Some(digits) = token.strip_prefix(marker)
                && !digits.is_empty()
            {
                return digits.chars().all(|c| c.is_ascii_digit());
            }
        }
        let rest = match *token {
            // `Pre-Release` spells the suffix out.
            "pre" => match tokens.get(ix + 1) {
                Some(&"release") => &tokens[ix + 2..],
                _ => &tokens[ix + 1..],
            },
            "rc" => &tokens[ix + 1..],
            _ => return false,
        };
        rest.len() == 1 && rest[0].chars().all(|c| c.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::{VersionKind, kind_of};

    fn at(date: &str) -> jiff::Timestamp {
        date.parse().unwrap()
    }

    fn kind_for(id: &str, released: &str) -> VersionKind {
        VersionKind::classify(id, "snapshot", Some(&at(released)))
    }

    #[test]
    fn a_bare_version_number_counts_as_a_pre_release() {
        // Shipped three days before 1.6.1, under a plain id.
        assert_eq!(
            kind_for("1.6", "2013-06-25T13:08:56Z"),
            VersionKind::Prerelease
        );
        assert_eq!(
            kind_for("1.7.1", "2013-10-23T00:00:00Z"),
            VersionKind::Prerelease
        );
    }

    #[test]
    fn snapshots_never_look_like_a_bare_version() {
        assert_eq!(
            kind_for("20w14a", "2020-04-02T14:28:06Z"),
            VersionKind::Snapshot
        );
        assert_eq!(
            kind_for("26.4-snapshot-10", "2026-11-17T00:00:00Z"),
            VersionKind::Snapshot
        );
        assert_eq!(
            kind_for("13w12~", "2013-03-19T00:00:00Z"),
            VersionKind::Snapshot
        );
    }

    #[test]
    fn a_real_release_keeps_its_type() {
        // The type check runs first, so a bare id never overrides it.
        assert_eq!(
            VersionKind::classify("1.21", "release", Some(&at("2024-06-13T00:00:00Z"))),
            VersionKind::Release
        );
    }

    #[test]
    fn every_modern_kind_wears_its_own_hue() {
        use super::VersionKind::{AprilFools, OldAlpha, OldBeta, Prerelease, Release, Snapshot};

        let modern = [Release, Snapshot, Prerelease, AprilFools];
        for (index, kind) in modern.iter().enumerate() {
            for other in &modern[index + 1..] {
                assert_ne!(
                    kind.color(),
                    other.color(),
                    "{kind:?} and {other:?} share a hue"
                );
            }
        }
        for kind in modern {
            assert_ne!(kind.color(), OldBeta.color(), "{kind:?} reads as history");
        }
        assert_eq!(OldBeta.color(), OldAlpha.color());
    }

    #[test]
    fn pre_releases_are_told_apart_from_snapshots() {
        assert_eq!(
            kind_for("1.21.11-rc3", "2025-12-02T00:00:00Z"),
            VersionKind::Prerelease
        );
        assert_eq!(
            kind_for("26.4-pre-2", "2026-11-27T00:00:00Z"),
            VersionKind::Prerelease
        );
        assert_eq!(
            kind_for("1.14.2 Pre-Release 4", "2019-05-22T00:00:00Z"),
            VersionKind::Prerelease
        );
        assert_eq!(
            kind_for("25w14a", "2025-04-02T00:00:00Z"),
            VersionKind::Snapshot
        );
        assert_eq!(
            kind_for("26.4-snapshot-10", "2026-11-17T00:00:00Z"),
            VersionKind::Snapshot
        );
    }

    #[test]
    fn april_fools_are_recognised_by_date_and_by_id() {
        // Released on April 1 UTC.
        assert_eq!(
            kind_for("24w14potato", "2024-04-01T12:00:00Z"),
            VersionKind::AprilFools
        );
        // Released a day early, so the id has to carry it.
        assert_eq!(
            kind_for("1.RV-Pre1", "2016-03-31T16:18:53Z"),
            VersionKind::AprilFools
        );
        // A nearby snapshot is not a joke update.
        assert_eq!(
            kind_for("20w14a", "2020-04-02T14:28:06Z"),
            VersionKind::Snapshot
        );
        assert_eq!(
            kind_for("21w13a", "2021-03-31T16:17:46Z"),
            VersionKind::Snapshot
        );
    }

    #[test]
    fn april_first_is_read_in_stockholm_time() {
        // 22:30 UTC on March 31 is already April 1 in Stockholm (CEST).
        assert_eq!(
            kind_for("26w99z", "2026-03-31T22:30:00Z"),
            VersionKind::AprilFools
        );
        // 22:30 UTC on April 1 is already April 2 there.
        assert_eq!(
            kind_for("26w99y", "2026-04-01T22:30:00Z"),
            VersionKind::Snapshot
        );
    }

    #[test]
    fn a_real_release_on_april_first_stays_a_release() {
        assert_eq!(
            VersionKind::classify("26.1.1", "release", Some(&at("2026-04-01T09:06:36Z"))),
            VersionKind::Release
        );
    }

    #[test]
    fn old_versions_keep_their_manifest_type() {
        assert_eq!(
            VersionKind::classify("b1.7.3", "old_beta", Some(&at("2011-07-08T00:00:00Z"))),
            VersionKind::OldBeta
        );
        assert_eq!(
            VersionKind::classify("a1.2.6", "old_alpha", Some(&at("2010-12-03T00:00:00Z"))),
            VersionKind::OldAlpha
        );
        // The type wins over the id shape.
        assert_eq!(
            VersionKind::classify("b1.2", "old_beta", Some(&at("2011-07-08T00:00:00Z"))),
            VersionKind::OldBeta
        );
    }

    #[test]
    fn a_version_without_a_release_date_still_reads_by_its_id() {
        assert_eq!(
            VersionKind::classify("1.21.11-rc3", "snapshot", None),
            VersionKind::Prerelease
        );
        // The date rule needs a date, so only the fixed ids carry a joke update.
        assert_eq!(
            VersionKind::classify("24w14potato", "snapshot", None),
            VersionKind::Snapshot
        );
        assert_eq!(
            VersionKind::classify("1.RV-Pre1", "snapshot", None),
            VersionKind::AprilFools
        );
    }

    #[test]
    fn only_a_type_the_manifest_uses_earns_a_tag() {
        let released = at("2024-06-13T10:00:00Z");
        assert_eq!(
            kind_of("1.21", "release", Some(&released)),
            Some(VersionKind::Release)
        );
        assert_eq!(kind_of("custom", "", Some(&released)), None);
        assert_eq!(kind_of("custom", "", None), None);
        // A type of its own invention is not read as the nearest manifest kind.
        assert_eq!(kind_of("custom", "modified", Some(&released)), None);
        assert_eq!(kind_of("custom", "Release", Some(&released)), None);
    }
}
