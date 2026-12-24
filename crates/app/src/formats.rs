//! The log formats that do not open here and may one day: what they are
//! called, how one is known, and where to ask for it.

use std::path::Path;

/// A log format under consideration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    /// A ground station's telemetry log, `.tlog`.
    Telemetry,
    /// A PX4 autopilot's log, `.ulg`.
    Px4,
}

impl Wanted {
    pub const ALL: [Self; 2] = [Self::Telemetry, Self::Px4];

    /// The most bytes of a file that [`Self::by_start`] looks at.
    #[cfg(not(target_arch = "wasm32"))]
    pub const START_LEN: usize = 9;

    /// The format of a file that starts with `data`, None when its first
    /// bytes are not one of these formats'.
    #[must_use]
    pub fn by_start(data: &[u8]) -> Option<Self> {
        if starts_as_tlog(data) {
            Some(Self::Telemetry)
        } else if data.starts_with(ULOG_START) {
            Some(Self::Px4)
        } else {
            None
        }
    }

    /// The format that the file name `name` claims.
    #[must_use]
    pub fn by_name(name: &str) -> Option<Self> {
        let extension = Path::new(name).extension()?;
        Self::ALL
            .into_iter()
            .find(|format| extension.eq_ignore_ascii_case(format.extension()))
    }

    /// The extension of its files, without the dot.
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Telemetry => "tlog",
            Self::Px4 => "ulg",
        }
    }

    /// The page where people ask for it.
    #[must_use]
    pub fn url(self) -> &'static str {
        match self {
            Self::Telemetry => "https://github.com/Poholos/aftermission/issues/2",
            Self::Px4 => "https://github.com/Poholos/aftermission/issues/3",
        }
    }
}

/// How a PX4 log starts, before a byte for its version.
const ULOG_START: &[u8] = b"ULog\x01\x12\x35";

/// Whether `data` starts as a telemetry log does: the time as eight bytes,
/// microseconds since 1970 with the high byte first, which is zero for any
/// date that can be meant, then a `MAVLink` 1 or 2 frame. A dataflash log
/// starts with a record, whose first byte is not zero.
fn starts_as_tlog(data: &[u8]) -> bool {
    data.first() == Some(&0) && matches!(data.get(8), Some(0xfe | 0xfd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_format_is_known_by_its_first_bytes() {
        let tlog = b"\0\x05\xd0\0\0\0\0\0\xfe";
        let ulog = b"ULog\x01\x12\x35\x01\0";
        assert_eq!(tlog.len(), Wanted::START_LEN);
        assert_eq!(Wanted::by_start(tlog), Some(Wanted::Telemetry));
        assert_eq!(Wanted::by_start(ulog), Some(Wanted::Px4));
        // a file cut off, or text that begins with the word
        assert_eq!(Wanted::by_start(&tlog[..8]), None);
        assert_eq!(Wanted::by_start(&ulog[..6]), None);
        assert_eq!(Wanted::by_start(b"ULog files are"), None);
        assert_eq!(Wanted::by_start(b""), None);
    }

    #[test]
    fn a_format_is_claimed_by_a_name() {
        assert_eq!(Wanted::by_name("a.tlog"), Some(Wanted::Telemetry));
        assert_eq!(Wanted::by_name("v1/A.ULG"), Some(Wanted::Px4));
        assert_eq!(Wanted::by_name("a.ulg.bin"), None);
        assert_eq!(Wanted::by_name("ulg"), None);
    }

    #[test]
    fn each_format_has_its_own_page() {
        // spelled out, since a wrong number would collect the votes for one
        // format under another, and look no different
        assert_eq!(
            Wanted::ALL.map(|format| (format.extension(), format.url())),
            [
                ("tlog", "https://github.com/Poholos/aftermission/issues/2"),
                ("ulg", "https://github.com/Poholos/aftermission/issues/3"),
            ]
        );
    }
}
