//! The times tmux keeps of clients, sessions, windows and panes
//! (creation, activity, last attached, the last rename, when a pane
//! died), as C's timeval: seconds and microseconds since the epoch,
//! ordered as timercmp orders them.

#![forbid(unsafe_code)]

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A time as seconds and microseconds since the epoch, compared like C's
/// timercmp. The default is the epoch, as a zeroed timeval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp {
    /// Seconds.
    pub sec: i64,
    /// Microseconds, from 0 to 999999.
    pub usec: i64,
}

impl Timestamp {
    /// The time now, as gettimeofday gives it. A clock before the epoch
    /// gives the epoch.
    pub fn now() -> Self {
        Self::from_duration(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default())
    }

    /// The time `since` the epoch.
    pub fn from_duration(since: Duration) -> Self {
        Self {
            sec: i64::try_from(since.as_secs()).unwrap_or(i64::MAX),
            usec: i64::from(since.subsec_micros()),
        }
    }

    /// The time since the epoch. A time before it gives zero.
    pub fn as_duration(self) -> Duration {
        match u64::try_from(self.sec) {
            Ok(sec) => Duration::new(sec, (self.usec.clamp(0, 999_999) * 1000) as u32),
            Err(_) => Duration::ZERO,
        }
    }

    /// `self` minus `earlier`, as timersub gives it: seconds that may be
    /// negative and microseconds from 0 to 999999.
    pub fn minus(self, earlier: Timestamp) -> Timestamp {
        let mut sec = self.sec - earlier.sec;
        let mut usec = self.usec - earlier.usec;
        if usec < 0 {
            sec -= 1;
            usec += 1_000_000;
        }
        Timestamp { sec, usec }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_as_timercmp() {
        let t = |sec, usec| Timestamp { sec, usec };
        assert!(t(1, 999_999) < t(2, 0));
        assert!(t(2, 1) > t(2, 0));
        assert_eq!(t(2, 5), t(2, 5));
    }

    #[test]
    fn subtracts_as_timersub() {
        let t = |sec, usec| Timestamp { sec, usec };
        assert_eq!(t(5, 100).minus(t(3, 200)), t(1, 999_900));
        assert_eq!(t(5, 300).minus(t(5, 100)), t(0, 200));
        assert_eq!(t(3, 0).minus(t(5, 0)), t(-2, 0));
    }

    #[test]
    fn converts_durations() {
        let d = Duration::new(12, 345_678_000);
        assert_eq!(Timestamp::from_duration(d), Timestamp { sec: 12, usec: 345_678 });
        assert_eq!(Timestamp::from_duration(d).as_duration(), d);
        assert_eq!(Timestamp { sec: -1, usec: 0 }.as_duration(), Duration::ZERO);
        let now = Timestamp::now();
        assert!(now.sec > 1_700_000_000 && (0..1_000_000).contains(&now.usec));
    }
}
