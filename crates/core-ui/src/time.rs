//! Pure-safe local timezone resolution (`/etc/localtime` TZif + `TZ` env var) with zero-allocation lookups.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const TZIF_HEADER_LEN: usize = 44;

/// Parsed local timezone transition table (TZif v1/v2/v3 or POSIX fixed offset).
#[derive(Clone, Debug, Default)]
pub struct LocalTimezone {
    /// Sorted `(transition_unix_secs, utoff_secs)` pairs.
    transitions: Vec<(i64, i32)>,
    /// Offset used before the first transition (or when `transitions` is empty).
    initial_offset: i32,
}

impl LocalTimezone {
    /// Loads the system local timezone from `TZ` environment variable or `/etc/localtime`.
    pub fn load_system() -> Self {
        if let Ok(tz) = std::env::var("TZ") {
            let trimmed = tz.trim();
            if !trimmed.is_empty() {
                if let Some(parsed) = Self::from_tz_env(trimmed) {
                    return parsed;
                }
            }
        }
        if let Ok(bytes) = std::fs::read("/etc/localtime") {
            if let Some(parsed) = Self::from_tzif_bytes(&bytes) {
                return parsed;
            }
        }
        Self::fixed_offset(0)
    }

    /// Creates a fixed-offset timezone (e.g. `0` for UTC, `-10800` for UTC-3).
    pub const fn fixed_offset(offset_secs: i32) -> Self {
        Self {
            transitions: Vec::new(),
            initial_offset: offset_secs,
        }
    }

    /// Resolves a `TZ` environment value (`:path`, `Region/City`, or basic POSIX TZ string).
    pub fn from_tz_env(tz: &str) -> Option<Self> {
        let spec = tz.strip_prefix(':').unwrap_or(tz).trim();
        if spec.is_empty() {
            return None;
        }
        let candidate = if spec.starts_with('/') {
            PathBuf::from(spec)
        } else {
            Path::new("/usr/share/zoneinfo").join(spec)
        };
        if candidate.is_file() {
            if let Ok(bytes) = std::fs::read(&candidate) {
                if let Some(parsed) = Self::from_tzif_bytes(&bytes) {
                    return Some(parsed);
                }
            }
        }
        parse_posix_fixed_tz(spec).map(Self::fixed_offset)
    }

    /// Parses a TZif v1/v2/v3/v4 binary buffer.
    pub fn from_tzif_bytes(data: &[u8]) -> Option<Self> {
        let h1 = parse_tzif_header(data, 0)?;
        if matches!(h1.version, b'2' | b'3' | b'4') {
            let v1_body_len = (h1.timecnt * 4)
                .checked_add(h1.timecnt)?
                .checked_add(h1.typecnt * 6)?
                .checked_add(h1.charcnt)?
                .checked_add(h1.leapcnt * 8)?
                .checked_add(h1.isstdcnt)?
                .checked_add(h1.isutcnt)?;
            let offset2 = TZIF_HEADER_LEN.checked_add(v1_body_len)?;
            if let Some(h2) = parse_tzif_header(data, offset2) {
                if let Some(parsed) = parse_tzif_body(data, offset2 + TZIF_HEADER_LEN, &h2, true) {
                    return Some(parsed);
                }
            }
        }
        parse_tzif_body(data, TZIF_HEADER_LEN, &h1, false)
    }

    /// Returns the UTC offset in seconds for `unix_secs`.
    pub fn offset_secs_at(&self, unix_secs: i64) -> i32 {
        if self.transitions.is_empty() {
            return self.initial_offset;
        }
        let idx = self.transitions.partition_point(|&(t, _)| t <= unix_secs);
        if idx == 0 {
            self.initial_offset
        } else {
            self.transitions[idx - 1].1
        }
    }

    /// Converts `unix_secs` to local `(hour, minute, second)` without allocating.
    pub fn local_hms(&self, unix_secs: i64) -> (u8, u8, u8) {
        let offset = self.offset_secs_at(unix_secs) as i64;
        let day_secs = (unix_secs + offset).rem_euclid(86_400);
        let hour = (day_secs / 3600) as u8;
        let min = ((day_secs % 3600) / 60) as u8;
        let sec = (day_secs % 60) as u8;
        (hour, min, sec)
    }

    /// Returns the current local `(hour, minute, second)` without allocating.
    pub fn now_local_hms(&self) -> (u8, u8, u8) {
        let unix_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.local_hms(unix_secs)
    }

    /// Converts `unix_secs` to local `(year, month 1..=12, day 1..=31, weekday 0=Mon..=6=Sun)`.
    #[must_use]
    pub fn local_ymd(&self, unix_secs: i64) -> (i32, u32, u32, u32) {
        let offset = self.offset_secs_at(unix_secs) as i64;
        let z = (unix_secs + offset).div_euclid(86_400) + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u32;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let y = (yoe as i64) + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
        // 1970-01-01 was Thursday (3 in 0=Mon..=6=Sun).
        let days_since_epoch = (unix_secs + offset).div_euclid(86_400);
        let weekday = (days_since_epoch + 3).rem_euclid(7) as u32;
        (year, m, d, weekday)
    }

    /// Returns the current local `(year, month 1..=12, day 1..=31, weekday 0=Mon..=6=Sun)`.
    #[must_use]
    pub fn now_local_ymd(&self) -> (i32, u32, u32, u32) {
        let unix_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.local_ymd(unix_secs)
    }

    /// Returns the number of days in `(year, month 1..=12)`.
    #[must_use]
    pub const fn days_in_month(year: i32, month: u32) -> u32 {
        match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) {
                    29
                } else {
                    28
                }
            }
            _ => 30,
        }
    }

    /// Returns the weekday (`0=Mon..=6=Sun`) for the 1st of `(year, month 1..=12)`.
    #[must_use]
    pub const fn first_weekday_of_month(year: i32, month: u32) -> u32 {
        let m = month as i32;
        let y = if m <= 2 { year - 1 } else { year };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        (days + 3).rem_euclid(7) as u32
    }
}

struct TzifHeader {
    version: u8,
    isutcnt: usize,
    isstdcnt: usize,
    leapcnt: usize,
    timecnt: usize,
    typecnt: usize,
    charcnt: usize,
}

fn read_be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

fn read_be_i32(data: &[u8], offset: usize) -> Option<i32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(i32::from_be_bytes(bytes))
}

fn read_be_i64(data: &[u8], offset: usize) -> Option<i64> {
    let bytes: [u8; 8] = data.get(offset..offset + 8)?.try_into().ok()?;
    Some(i64::from_be_bytes(bytes))
}

fn parse_tzif_header(data: &[u8], offset: usize) -> Option<TzifHeader> {
    let hdr = data.get(offset..offset + TZIF_HEADER_LEN)?;
    if &hdr[0..4] != b"TZif" {
        return None;
    }
    Some(TzifHeader {
        version: hdr[4],
        isutcnt: read_be_u32(hdr, 20)? as usize,
        isstdcnt: read_be_u32(hdr, 24)? as usize,
        leapcnt: read_be_u32(hdr, 28)? as usize,
        timecnt: read_be_u32(hdr, 32)? as usize,
        typecnt: read_be_u32(hdr, 36)? as usize,
        charcnt: read_be_u32(hdr, 40)? as usize,
    })
}

fn parse_tzif_body(
    data: &[u8],
    body_start: usize,
    hdr: &TzifHeader,
    is_64bit: bool,
) -> Option<LocalTimezone> {
    let time_size = if is_64bit { 8 } else { 4 };
    let times_len = hdr.timecnt.checked_mul(time_size)?;
    let types_idx_start = body_start.checked_add(times_len)?;
    let ttinfo_start = types_idx_start.checked_add(hdr.timecnt)?;
    let ttinfo_len = hdr.typecnt.checked_mul(6)?;
    let end = ttinfo_start.checked_add(ttinfo_len)?;
    if end > data.len() || hdr.typecnt == 0 {
        return None;
    }

    let mut type_offsets = Vec::with_capacity(hdr.typecnt);
    for i in 0..hdr.typecnt {
        let utoff = read_be_i32(data, ttinfo_start + i * 6)?;
        type_offsets.push(utoff);
    }

    let initial_offset = type_offsets[0];
    let mut transitions = Vec::with_capacity(hdr.timecnt);
    for i in 0..hdr.timecnt {
        let t = if is_64bit {
            read_be_i64(data, body_start + i * 8)?
        } else {
            read_be_i32(data, body_start + i * 4)? as i64
        };
        let type_idx = *data.get(types_idx_start + i)? as usize;
        let utoff = *type_offsets.get(type_idx)?;
        transitions.push((t, utoff));
    }

    Some(LocalTimezone {
        transitions,
        initial_offset,
    })
}

/// Parses a basic POSIX TZ string such as `UTC0`, `GMT+3`, `<-03>3`, `EST5`.
fn parse_posix_fixed_tz(spec: &str) -> Option<i32> {
    let bytes = spec.as_bytes();
    let mut i = 0;
    if bytes.get(i) == Some(&b'<') {
        i += 1;
        while i < bytes.len() && bytes[i] != b'>' {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        i += 1;
    } else {
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
    }
    if i == 0 || i >= bytes.len() {
        return None;
    }
    let rest = &spec[i..];
    // POSIX TZ offset sign is inverted relative to ISO-8601:
    // `UTC+3` or `<-03>3` means 3 hours WEST of UTC (offset = -10800s).
    let (sign, digits) = if let Some(r) = rest.strip_prefix('+') {
        (-1i32, r)
    } else if let Some(r) = rest.strip_prefix('-') {
        (1i32, r)
    } else {
        (-1i32, rest)
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit() && c != ':')
        .unwrap_or(digits.len());
    let num_part = &digits[..end];
    if num_part.is_empty() {
        return None;
    }
    let mut parts = num_part.split(':');
    let hours: i32 = parts.next()?.parse().ok()?;
    let mins: i32 = parts.next().unwrap_or("0").parse().ok()?;
    let secs: i32 = parts.next().unwrap_or("0").parse().ok()?;
    Some(sign * (hours * 3600 + mins * 60 + secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_tz_strings_parse_with_inverted_sign() {
        assert_eq!(parse_posix_fixed_tz("UTC0"), Some(0));
        assert_eq!(parse_posix_fixed_tz("<-03>3"), Some(-3 * 3600));
        assert_eq!(parse_posix_fixed_tz("GMT-5"), Some(5 * 3600));
        assert_eq!(parse_posix_fixed_tz("IST-5:30"), Some(5 * 3600 + 1800));
    }

    #[test]
    fn tzif_v2_parses_transitions_and_computes_hms() {
        // Minimal synthetic TZif v2 with 1 transition at t=1000 switching from UTC+0 to UTC-3.
        let mut buf = Vec::new();
        // v1 header (timecnt=0, typecnt=1, charcnt=4)
        buf.extend_from_slice(b"TZif2");
        buf.extend_from_slice(&[0u8; 15]);
        buf.extend_from_slice(&0u32.to_be_bytes()); // isutcnt
        buf.extend_from_slice(&0u32.to_be_bytes()); // isstdcnt
        buf.extend_from_slice(&0u32.to_be_bytes()); // leapcnt
        buf.extend_from_slice(&0u32.to_be_bytes()); // timecnt
        buf.extend_from_slice(&1u32.to_be_bytes()); // typecnt
        buf.extend_from_slice(&4u32.to_be_bytes()); // charcnt
                                                    // v1 body: 1 ttinfo (6 bytes) + 4 chars
        buf.extend_from_slice(&0i32.to_be_bytes());
        buf.extend_from_slice(&[0, 0]);
        buf.extend_from_slice(b"UTC\0");

        // v2 header (timecnt=1, typecnt=2, charcnt=4)
        buf.extend_from_slice(b"TZif2");
        buf.extend_from_slice(&[0u8; 15]);
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes());
        buf.extend_from_slice(&1u32.to_be_bytes()); // timecnt = 1
        buf.extend_from_slice(&2u32.to_be_bytes()); // typecnt = 2
        buf.extend_from_slice(&4u32.to_be_bytes());
        // v2 body: transition time (i64) = 1000, type index = 1
        buf.extend_from_slice(&1000i64.to_be_bytes());
        buf.push(1);
        // ttinfo 0: UTC+0, ttinfo 1: UTC-3 (-10800)
        buf.extend_from_slice(&0i32.to_be_bytes());
        buf.extend_from_slice(&[0, 0]);
        buf.extend_from_slice(&(-10800i32).to_be_bytes());
        buf.extend_from_slice(&[0, 0]);
        buf.extend_from_slice(b"UTC\0");

        let tz = LocalTimezone::from_tzif_bytes(&buf).expect("valid TZif2");
        assert_eq!(tz.offset_secs_at(500), 0);
        assert_eq!(tz.offset_secs_at(1000), -10800);
        assert_eq!(tz.local_hms(86_400 + 3600), (22, 0, 0));
    }
}
