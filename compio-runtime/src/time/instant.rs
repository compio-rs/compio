use std::{
    ops::{Add, AddAssign, Sub, SubAssign},
    time::Duration,
};

/// A measurement of a monotonically nondecreasing clock aligned with the active
/// [`Runtime`](crate::Runtime)'s [`Clock`](super::Clock).
///
/// Unlike [`std::time::Instant`], [`Instant::now`] and [`Instant::elapsed`]
/// read from the active runtime's configured clock when one is installed.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Instant {
    std: std::time::Instant,
}

impl Instant {
    /// Returns an instant corresponding to "now" on the active runtime's clock,
    /// or [`std::time::Instant::now`] when no custom clock is active or outside
    /// a runtime.
    pub fn now() -> Self {
        super::now()
    }

    /// Creates an [`Instant`] from a [`std::time::Instant`].
    pub const fn from_std(std: std::time::Instant) -> Self {
        Self { std }
    }

    /// Converts this [`Instant`] into the underlying [`std::time::Instant`].
    pub const fn into_std(self) -> std::time::Instant {
        self.std
    }

    /// Returns the amount of time elapsed since this instant was created,
    /// according to [`Instant::now`], or zero if this instant is later than
    /// the current instant.
    pub fn elapsed(&self) -> Duration {
        Self::now().saturating_duration_since(*self)
    }

    /// Returns the amount of time elapsed from `earlier` to this instant,
    /// saturating to [`Duration::ZERO`] if `earlier` is later than `self`.
    pub fn duration_since(&self, earlier: Self) -> Duration {
        self.std.saturating_duration_since(earlier.std)
    }

    /// Returns the amount of time elapsed from `earlier` to this instant, or
    /// `None` if `earlier` is later than `self`.
    pub fn checked_duration_since(&self, earlier: Self) -> Option<Duration> {
        self.std.checked_duration_since(earlier.std)
    }

    /// Returns the amount of time elapsed from `earlier` to this instant,
    /// saturating to [`Duration::ZERO`] if `earlier` is later than `self`.
    pub fn saturating_duration_since(&self, earlier: Self) -> Duration {
        self.std.saturating_duration_since(earlier.std)
    }

    /// Returns `Some(t)` where `t` is the time `self + duration` if `t` can be
    /// represented as `Instant`, `None` otherwise.
    pub fn checked_add(&self, duration: Duration) -> Option<Self> {
        self.std.checked_add(duration).map(Self::from_std)
    }

    /// Returns `Some(t)` where `t` is the time `self - duration` if `t` can be
    /// represented as `Instant`, `None` otherwise.
    pub fn checked_sub(&self, duration: Duration) -> Option<Self> {
        self.std.checked_sub(duration).map(Self::from_std)
    }
}

impl From<std::time::Instant> for Instant {
    fn from(std: std::time::Instant) -> Self {
        Self::from_std(std)
    }
}

impl From<Instant> for std::time::Instant {
    fn from(instant: Instant) -> Self {
        instant.into_std()
    }
}

impl Add<Duration> for Instant {
    type Output = Self;

    fn add(self, rhs: Duration) -> Self::Output {
        Self::from_std(self.std + rhs)
    }
}

impl AddAssign<Duration> for Instant {
    fn add_assign(&mut self, rhs: Duration) {
        self.std += rhs;
    }
}

impl Sub<Duration> for Instant {
    type Output = Self;

    fn sub(self, rhs: Duration) -> Self::Output {
        Self::from_std(self.std - rhs)
    }
}

impl SubAssign<Duration> for Instant {
    fn sub_assign(&mut self, rhs: Duration) {
        self.std -= rhs;
    }
}

impl Sub<Instant> for Instant {
    type Output = Duration;

    fn sub(self, rhs: Instant) -> Self::Output {
        self.saturating_duration_since(rhs)
    }
}
