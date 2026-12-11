//! Calendar arithmetic shared by the adapters that must format a UTC
//! timestamp for a vendor's signing scheme.
//!
//! Two adapters need this — Akamai's EdgeGrid and CloudFront's SigV4 —
//! and both want a different format string over the same underlying
//! question: what is the civil date for this instant? Extracting it here
//! rather than duplicating the algorithm keeps one implementation to be
//! wrong in, which matters more than usual because a signing timestamp
//! that is subtly off produces an authentication failure the vendor
//! explains badly.
//!
//! Still no date/time crate. This is one public-domain function and two
//! format strings; a dependency would be a larger surface than the
//! problem.

/// Howard Hinnant's `civil_from_days`: days-since-epoch to a proleptic
/// Gregorian `(year, month, day)`. Public-domain algorithm; see
/// <http://howardhinnant.github.io/date_algorithms.html>.
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097); // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

/// Split a Unix timestamp into `(year, month, day, hour, minute, second)`
/// in UTC.
pub(crate) fn utc_parts(unix_seconds: i64) -> (i64, u32, u32, i64, i64, i64) {
    let days = unix_seconds.div_euclid(86_400);
    let secs_of_day = unix_seconds.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (
        y,
        m,
        d,
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_epoch_is_the_first_of_january_nineteen_seventy() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(utc_parts(0), (1970, 1, 1, 0, 0, 0));
    }

    #[test]
    fn a_known_instant_decomposes_correctly() {
        // 2026-08-25T09:30:07Z
        let (y, m, d, hh, mm, ss) = utc_parts(1_787_650_207);
        assert_eq!((y, m, d, hh, mm, ss), (2026, 8, 25, 9, 30, 7));
    }

    #[test]
    fn leap_day_is_handled() {
        // 2024-02-29T00:00:00Z — the case a naive day/365 calculation gets
        // wrong, and the one that would produce an authentication failure
        // exactly once every four years.
        assert_eq!(utc_parts(1_709_164_800).0, 2024);
        assert_eq!(
            (utc_parts(1_709_164_800).1, utc_parts(1_709_164_800).2),
            (2, 29)
        );
    }

    #[test]
    fn instants_before_the_epoch_do_not_panic() {
        // div_euclid/rem_euclid rather than / and %: the difference shows
        // up only for negative inputs, and silently produces a wrong date
        // if someone "simplifies" it later.
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
    }
}
