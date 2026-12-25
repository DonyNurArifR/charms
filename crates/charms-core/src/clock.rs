//! The monotonic clock behind the timing statistics and the wait deadlines.
//!
//! WebAssembly targets (wasm32-unknown-unknown) have no clock in the standard library: `Instant::now()` panics
//! there. The browser build runs one thread and never waits on a deadline, so on those targets every instant is the
//! same point, and every elapsed time is zero. Native targets use the real clock.

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use std::time::Instant;

#[cfg(target_arch = "wasm32")]
mod stub {
    use std::ops::{Add, Sub};
    use std::time::Duration;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub(crate) struct Instant;

    impl Instant {
        pub(crate) fn now() -> Self {
            Instant
        }

        pub(crate) fn elapsed(&self) -> Duration {
            Duration::ZERO
        }

        pub(crate) fn duration_since(&self, _earlier: Instant) -> Duration {
            Duration::ZERO
        }
    }

    impl Add<Duration> for Instant {
        type Output = Instant;

        fn add(self, _rhs: Duration) -> Instant {
            Instant
        }
    }

    impl Sub<Instant> for Instant {
        type Output = Duration;

        fn sub(self, _rhs: Instant) -> Duration {
            Duration::ZERO
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) use stub::Instant;
