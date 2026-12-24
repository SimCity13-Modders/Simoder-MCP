#![forbid(unsafe_code)]

//! Typed log query filters and Simoder log-line severity parsing for `simoder_get_logs`.

use strum::{EnumString, IntoStaticStr};

/// Maximum number of leading bracketed tags inspected when locating a severity tag.
const MAX_LEADING_TAGS: usize = 4;

/// Minimum severity accepted by a [`LogQuery`], ordered `Trace < Debug < Info < Warn < Error`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, EnumString, IntoStaticStr)]
#[strum(serialize_all = "lowercase", ascii_case_insensitive)]
#[repr(u8)]
pub enum LogLevelFilter {
    /// Trace severity (`TRACE`), the most verbose level.
    Trace = 0,
    /// Debug severity (`DEBUG`).
    Debug = 1,
    /// Informational severity (`INFO`).
    Info = 2,
    /// Warning severity (`WARN`).
    Warn = 3,
    /// Error severity (`ERROR`), the most severe level.
    Error = 4,
}

impl LogLevelFilter {
    /// Return the canonical lowercase label (`trace`, `debug`, `info`, `warn`, `error`).
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

/// Typed filter envelope for [`super::HostDispatchProvider::get_logs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogQuery<'a> {
    /// Optional exact mod ID matched as a bracketed `[modId]` tag anywhere in the line.
    pub mod_id: Option<&'a str>,
    /// Maximum number of matching lines returned (`<= 0` selects the live backend default).
    pub limit: i64,
    /// Optional minimum severity; lines without a recognized severity tag are excluded when set.
    pub level: Option<LogLevelFilter>,
    /// Optional bracketed source/module tag matched as `[source]`.
    pub source: Option<&'a str>,
    /// Optional substring the raw line must contain.
    pub contains: Option<&'a str>,
}

impl<'a> LogQuery<'a> {
    /// Construct a backward-compatible query filtering only by `mod_id` and `limit`.
    pub const fn new(mod_id: Option<&'a str>, limit: i64) -> Self {
        Self {
            mod_id,
            limit,
            level: None,
            source: None,
            contains: None,
        }
    }

    /// Return `true` when `line` satisfies every active filter.
    pub fn matches(&self, line: &str) -> bool {
        if let Some(min_level) = self.level {
            match parse_log_line_level(line) {
                Some(level) if level >= min_level => {}
                _ => return false,
            }
        }
        if let Some(mod_id) = self.mod_id
            && !contains_bracketed_tag(line, mod_id)
        {
            return false;
        }
        if let Some(source) = self.source
            && !contains_bracketed_tag(line, source)
        {
            return false;
        }
        if let Some(contains) = self.contains
            && !line.contains(contains)
        {
            return false;
        }
        true
    }
}

/// Parse the severity tag of one Simoder log line.
///
/// Recognizes the canonical format
/// `[YYYY-MM-DD HH:MM:SS.mmm] [SOURCE] [MODULE] [LEVEL] [Ttid] message` and the timestamp-free
/// fallback `[SOURCE] [MODULE] [LEVEL] message`. Returns `None` when the line has no recognized
/// severity tag, so fragments and noise cannot pass a minimum-level filter.
fn parse_log_line_level(line: &str) -> Option<LogLevelFilter> {
    let mut rest = line.trim_start();
    let mut tags: [Option<&str>; MAX_LEADING_TAGS] = [None; MAX_LEADING_TAGS];
    let mut index = 0;
    while index < MAX_LEADING_TAGS {
        let Some(after_open) = rest.strip_prefix('[') else {
            break;
        };
        let Some(close) = after_open.find(']') else {
            break;
        };
        tags[index] = Some(&after_open[..close]);
        index += 1;
        let after = &after_open[close + 1..];
        rest = after.strip_prefix(' ').unwrap_or(after);
    }
    let level_index = if tags[0].is_some_and(is_timestamp_tag) {
        3
    } else {
        2
    };
    tags.get(level_index)
        .copied()
        .flatten()?
        .parse::<LogLevelFilter>()
        .ok()
}

/// Return `true` when a bracketed log tag is a timestamp (`HH:MM:SS` or `YYYY-MM-DD HH:MM:SS.mmm`).
fn is_timestamp_tag(tag: &str) -> bool {
    tag.contains(':')
        && tag
            .chars()
            .all(|ch| ch.is_ascii_digit() || matches!(ch, '-' | ':' | '.' | ' ' | 'T'))
}

/// Return `true` when `line` contains `[{value}]` as a bracketed tag.
fn contains_bracketed_tag(line: &str, value: &str) -> bool {
    line.match_indices('[').any(|(index, _)| {
        line[index + 1..]
            .strip_prefix(value)
            .is_some_and(|tail| tail.starts_with(']'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Severity ordering and case-insensitive parsing follow the canonical Simoder levels.
    #[test]
    fn level_filter_orders_and_parses_severities() {
        assert!(LogLevelFilter::Trace < LogLevelFilter::Debug);
        assert!(LogLevelFilter::Debug < LogLevelFilter::Info);
        assert!(LogLevelFilter::Info < LogLevelFilter::Warn);
        assert!(LogLevelFilter::Warn < LogLevelFilter::Error);
        assert_eq!("WARN".parse::<LogLevelFilter>(), Ok(LogLevelFilter::Warn));
        assert_eq!("error".parse::<LogLevelFilter>(), Ok(LogLevelFilter::Error));
        assert!("verbose".parse::<LogLevelFilter>().is_err());
        assert_eq!(LogLevelFilter::Info.as_str(), "info");
    }

    /// Both canonical and timestamp-free lines yield severity, while fragments yield `None`.
    #[test]
    fn line_severity_requires_a_recognized_level_tag() {
        assert_eq!(
            parse_log_line_level(
                "[2026-01-02 03:04:05.123] [LOADER] [simoder-d3d9] [INFO] [42] boot"
            ),
            Some(LogLevelFilter::Info)
        );
        assert_eq!(
            parse_log_line_level("[LOADER] [simoder-d3d9] [WARN] fallback message"),
            Some(LogLevelFilter::Warn)
        );
        assert_eq!(
            parse_log_line_level("[10:00:00] [MOD] [sample.mod] [ERROR] legacy timestamp"),
            Some(LogLevelFilter::Error)
        );
        assert_eq!(
            parse_log_line_level("[LOADER] [simoder-d3d9] [NOTICE] unknown"),
            None
        );
        assert_eq!(parse_log_line_level("plain fragment without tags"), None);
    }

    /// Combined filters require one line to satisfy every active predicate.
    #[test]
    fn log_query_combines_all_active_filters() {
        let query = LogQuery {
            mod_id: Some("sample.mod"),
            limit: 10,
            level: Some(LogLevelFilter::Warn),
            source: Some("MOD"),
            contains: Some("reloaded"),
        };
        assert!(
            query.matches(
                "[2026-01-02 03:04:05.123] [MOD] [sample.mod] [WARN] [1] reloaded settings"
            )
        );
        assert!(
            !query.matches(
                "[2026-01-02 03:04:05.123] [MOD] [sample.mod] [INFO] [1] reloaded settings"
            )
        );
        assert!(
            !query.matches(
                "[2026-01-02 03:04:05.123] [GAME] [sample.mod] [WARN] [1] reloaded settings"
            )
        );
        assert!(
            !query
                .matches("[2026-01-02 03:04:05.123] [MOD] [sample.mod] [WARN] [1] settings saved")
        );
    }
}
