//! Turns the tail of unit.log into groups of like lines.
//!
//! A line is first cleaned: addresses, e-mail names, query strings, passwords
//! and long random words are replaced, so neither the page nor a copy of it
//! holds them.  Then its numbers are replaced too, and lines that are equal
//! after that form one group, with a count and a few examples.
//!
//! Cleaning works on known shapes.  An application can print a secret in a
//! shape that is not known here, so the result still needs the access key.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::time::SystemTime;

/// How much of the end of the log is read.
const MAX_TAIL: u64 = 2 * 1024 * 1024;
const MAX_GROUPS: usize = 200;
const MAX_EXAMPLES: usize = 3;
/// Lines in one piece of the log.
const MAX_PIECE: usize = 400;
/// Characters of one line that are kept.
const MAX_LINE: usize = 600;
const HOUR: i64 = 3600;

/// One line of the log after cleaning.
struct Line {
    /// Seconds in the local time of the server that wrote the log.
    time: i64,
    /// "alert", "error" and so on, or "output" for what an application wrote.
    level: String,
    text: String,
}

pub(crate) struct Log {
    lines: Vec<Line>,
    /// Now, in the same local time as the lines.
    now: i64,
    /// The file is longer than what was read.
    cut: bool,
}

impl Log {
    pub(crate) fn read(path: &Path) -> io::Result<Log> {
        // unitd in a container often logs to a pipe or a terminal, and
        // reading one of these would block or steal the output.
        if !std::fs::metadata(path)?.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "it is not a regular file"));
        }
        let mut file = File::open(path)?;
        let metadata = file.metadata()?;
        let from = metadata.len().saturating_sub(MAX_TAIL);
        file.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        file.take(MAX_TAIL).read_to_end(&mut bytes)?;
        let text = String::from_utf8_lossy(&bytes);
        let text = if from > 0 {
            text.split_once('\n').map_or("", |(_, rest)| rest)
        } else {
            &text
        };
        // The log has no time zone.  The file was last written when its last
        // line was, so its age leads from that line to now.
        let age = metadata
            .modified()
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .map_or(0, |age| age.as_secs() as i64);
        Ok(Log::parse(text, age, from > 0))
    }

    fn parse(text: &str, age: i64, cut: bool) -> Log {
        let mut lines: Vec<Line> = Vec::new();
        let mut time = None;
        for raw in text.lines().filter(|line| !line.trim().is_empty()) {
            let (level, text) = match parse_head(raw) {
                Some((at, level, text)) => {
                    time = Some(at);
                    (level, text)
                }
                None => ("output", raw),
            };
            // Output before the first dated line has no time: skip it.
            let Some(time) = time else { continue };
            lines.push(Line {
                time,
                level: level.to_string(),
                text: clean(&text.chars().take(MAX_LINE).collect::<String>()),
            });
        }
        let now = lines.last().map_or(0, |line| line.time) + age;
        Log { lines, now, cut }
    }

    /// The groups, those that need a look first.
    pub(crate) fn groups(&self) -> serde_json::Value {
        struct Group<'a> {
            level: &'a str,
            pattern: String,
            count: usize,
            recent: usize,
            first: i64,
            last: i64,
            examples: Vec<&'a Line>,
        }

        let start = self.lines.first().map_or(self.now, |line| line.time);
        let hour_ago = self.now - HOUR;
        let mut index: HashMap<(&str, String), usize> = HashMap::new();
        let mut groups: Vec<Group> = Vec::new();
        for line in &self.lines {
            let pattern = without_numbers(&line.text);
            let at = *index.entry((&line.level, pattern.clone())).or_insert_with(|| {
                groups.push(Group {
                    level: &line.level,
                    pattern,
                    count: 0,
                    recent: 0,
                    first: line.time,
                    last: line.time,
                    examples: Vec::new(),
                });
                groups.len() - 1
            });
            let group = &mut groups[at];
            group.count += 1;
            group.recent += usize::from(line.time > hour_ago);
            group.last = line.time;
            // The newest examples say most.
            if group.examples.len() == MAX_EXAMPLES {
                group.examples.remove(0);
            }
            group.examples.push(line);
        }

        // The hours before the last one; none when the log is that young.
        let hours_before = (hour_ago - start) as f64 / HOUR as f64;
        let change = |group: &Group| {
            if hours_before <= 0.0 || group.recent == 0 {
                "same"
            } else if group.first > hour_ago {
                "new"
            } else if group.recent >= 5
                && group.recent as f64 > 3.0 * (group.count - group.recent) as f64 / hours_before.max(1.0)
            {
                "up"
            } else {
                "same"
            }
        };
        let rank = |group: &Group| {
            let bad = is_bad(group.level);
            match (bad && group.recent > 0, change(group) != "same") {
                (true, true) => 0,
                (true, false) => 1,
                (false, true) => 2,
                (false, false) => 3,
            }
        };
        groups.sort_by_key(|group| (rank(group), std::cmp::Reverse(group.last)));
        let total = groups.len();

        serde_json::json!({
            "from": format_time(start),
            "now": format_time(self.now),
            "lines": self.lines.len(),
            "cut": self.cut,
            "total": total,
            "groups": groups.iter().take(MAX_GROUPS).map(|group| serde_json::json!({
                "level": group.level,
                "bad": is_bad(group.level),
                "pattern": group.pattern,
                "count": group.count,
                "recent": group.recent,
                "change": change(group),
                "last": format_time(group.last),
                "examples": group.examples.iter().map(|line| serde_json::json!({
                    "time": format_time(line.time),
                    "text": line.text,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }

    /// The lines at most `minutes` away from `at`.
    pub(crate) fn piece(&self, at: i64, minutes: i64) -> serde_json::Value {
        let near: Vec<&Line> = self
            .lines
            .iter()
            .filter(|line| (line.time - at).abs() <= minutes * 60)
            .collect();
        // Too many: keep those around the moment itself.
        let middle = near.iter().position(|line| line.time >= at).unwrap_or(near.len());
        let from = middle
            .saturating_sub(MAX_PIECE / 2)
            .min(near.len().saturating_sub(MAX_PIECE));
        let shown: Vec<_> = near
            .iter()
            .skip(from)
            .take(MAX_PIECE)
            .map(|line| serde_json::json!({"time": format_time(line.time), "level": line.level, "text": line.text}))
            .collect();
        serde_json::json!({ "total": near.len(), "lines": shown })
    }
}

fn is_bad(level: &str) -> bool {
    matches!(level, "emerg" | "alert" | "crit" | "error")
}

/// "2026/12/25 03:14:01.123 [alert] 12#34 *5 text", as nxt_log.c writes it.
fn parse_head(line: &str) -> Option<(i64, &str, &str)> {
    let time = parse_time(line.get(..19)?)?;
    let (_, rest) = line.get(19..)?.split_once('[')?;
    let (level, rest) = rest.split_once("] ")?;
    if !matches!(
        level,
        "emerg" | "alert" | "crit" | "error" | "warn" | "notice" | "info" | "debug"
    ) {
        return None;
    }
    // The numbers of the process, the thread and the connection.
    let mut text = rest;
    if let Some((ids, after)) = text.split_once(' ') {
        if ids.contains('#') && ids.bytes().all(|byte| byte.is_ascii_digit() || byte == b'#') {
            text = after;
        }
    }
    if let Some((id, after)) = text.split_once(' ') {
        if id
            .strip_prefix('*')
            .is_some_and(|id| id.bytes().all(|byte| byte.is_ascii_digit()))
        {
            text = after;
        }
    }
    Some((time, level, text))
}

/// "2026/12/25 03:14:01" or, from the page, "2026-12-25T03:14:01", in seconds.
pub(crate) fn parse_time(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() != 19 {
        return None;
    }
    let number = |from: usize, to: usize| -> Option<i64> {
        bytes[from..to].iter().try_fold(0, |sum, byte| {
            byte.is_ascii_digit().then(|| sum * 10 + i64::from(byte - b'0'))
        })
    };
    let separators = [bytes[4], bytes[7], bytes[10], bytes[13], bytes[16]];
    if &separators != b"// ::" && &separators != b"--T::" {
        return None;
    }
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Days since 1970-01-01, counting years from March.
    let year = if month <= 2 { year - 1 } else { year };
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = 365 * year + year / 4 - year / 100 + year / 400 + day_of_year - 719_468;
    Some(days * 86_400 + hour * HOUR + minute * 60 + second)
}

fn format_time(time: i64) -> String {
    let (days, second) = (time.div_euclid(86_400), time.rem_euclid(86_400));
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        year,
        month,
        day,
        second / HOUR,
        second % HOUR / 60,
        second % 60
    )
}

const REMOVED: &str = "<cut>";

/// Whether a name says that its value is a secret.
pub(crate) fn names_a_secret(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "api-key",
        "authorization",
        "cookie",
        "session",
        "private_key",
        "access_key",
    ]
    .iter()
    .any(|word| name.contains(word))
}

fn clean(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    // Words still to remove: the value after "password:" or "Bearer".
    let mut remove = false;
    let is_break =
        |c: char| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '`' | ',' | ';' | '(' | ')');
    let mut rest = line;
    while let Some(first) = rest.chars().next() {
        if is_break(first) {
            out.push(if first.is_control() { ' ' } else { first });
            rest = &rest[first.len_utf8()..];
            continue;
        }
        let end = rest.find(is_break).unwrap_or(rest.len());
        let word = &rest[..end];
        rest = &rest[end..];

        let bare = word.trim_end_matches([':', '=']);
        if matches!(word, ":" | "=" | "=>") {
            out.push_str(word);
        } else if matches!(bare.to_ascii_lowercase().as_str(), "bearer" | "basic") {
            out.push_str(word);
            remove = true;
        } else if remove {
            out.push_str(REMOVED);
            remove = false;
        } else if names_a_secret(bare) && !word.contains(['=', ':', '/']) {
            // "password hunter2" cannot be told from prose, so the next word
            // goes only when a sign or a quote follows the name.
            out.push_str(word);
            remove = rest
                .trim_start_matches(['"', '\''])
                .trim_start()
                .starts_with([':', '=']);
        } else if bare.len() < word.len() && bare.to_ascii_lowercase().ends_with("cookie") {
            // A Cookie header is a list of values.
            out.push_str(word);
            out.push(' ');
            out.push_str(REMOVED);
            break;
        } else if names_a_secret(bare) && bare.len() < word.len() {
            out.push_str(word);
            remove = true;
        } else {
            out.push_str(&clean_word(word));
        }
    }
    out
}

fn clean_word(word: &str) -> String {
    if let Some(at) = word.find(['=', ':']) {
        if at + 1 < word.len() && names_a_secret(&word[..at]) {
            return format!("{}{}", &word[..=at], REMOVED);
        }
    }
    // A query string can hold anything a visitor typed.
    if let Some((path, query)) = word.split_once('?') {
        if !query.is_empty() {
            return format!("{}?{}", clean_word(path), REMOVED);
        }
    }
    if let Some((scheme, rest)) = word.split_once("://") {
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
        return format!("{}://{}{}", scheme, clean_word(host), clean_word(path));
    }
    if let Some((name, host)) = word.split_once('@') {
        if !name.is_empty() && host.contains('.') {
            return "<email>".to_string();
        }
    }
    let ipv6 = word.trim_matches(['[', ']', '.', ':']);
    let ipv6 = ipv6.split_once(']').map_or(ipv6, |(address, _)| address);
    if word.matches(':').count() >= 2
        && [ipv6, word].iter().any(|address| {
            address
                .parse::<Ipv6Addr>()
                .is_ok_and(|address| !address.is_unspecified())
        })
    {
        return "<address>".to_string();
    }

    // Runs of digits and dots that are an IPv4 address, and long words that
    // mix letters and digits, as keys and hashes do.
    let mut out = String::with_capacity(word.len());
    let mut rest = word;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        if digits > 0 {
            let run = &rest[..digits];
            let address = run.trim_end_matches('.');
            if address.parse::<Ipv4Addr>().is_ok() {
                out.push_str("<address>");
                out.push_str(&run[address.len()..]);
                rest = &rest[digits..];
                continue;
            }
        }
        let end = rest
            .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_' | '+' | '='))
            .unwrap_or(rest.len());
        if end == 0 {
            let first = rest.chars().next().map_or(1, char::len_utf8);
            out.push_str(&rest[..first]);
            rest = &rest[first..];
            continue;
        }
        let run = &rest[..end];
        let mixed = run.bytes().any(|b| b.is_ascii_digit()) && run.bytes().any(|b| b.is_ascii_alphabetic());
        out.push_str(if run.len() >= 20 && mixed { REMOVED } else { run });
        rest = &rest[end..];
    }
    out
}

/// The pattern of a line: "<n>" for each number, but not for one that says
/// what happened, as in "exited on signal 11" or "(13: Permission denied)".
fn without_numbers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        let says_what = ["code ", "signal ", "status ", "errno "]
            .iter()
            .any(|word| out.ends_with(word))
            || (out.ends_with('(') && rest[end..].starts_with(": "));
        out.push_str(if says_what { &rest[..end] } else { "<n>" });
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_go_both_ways() {
        for text in [
            "1970-01-01T00:00:00",
            "2024-02-29T23:59:59",
            "2026-12-25T03:14:01",
            "2100-03-01T00:00:00",
        ] {
            assert_eq!(format_time(parse_time(text).unwrap()), text);
        }
        assert_eq!(parse_time("2026/12/25 03:14:01"), Some(1_798_168_441));
        for bad in [
            "",
            "2026-13-01T00:00:00",
            "2026-12-25 03:14:01",
            "2026/12/25 0é:14:0",
            "x",
        ] {
            assert_eq!(parse_time(bad), None, "{}", bad);
        }
    }

    #[test]
    fn secrets_and_addresses_go() {
        for (raw, cleaned) in [
            ("client 10.1.2.3:4567 closed", "client <address>:4567 closed"),
            ("from [2001:db8::1]:80 and 2001:db8::2", "from <address> and <address>"),
            ("GET /search?q=ann&key=1 HTTP/1.1", "GET /search?<cut> HTTP/1.1"),
            ("password=hunter2 next", "password=<cut> next"),
            ("password: hunter2 next", "password: <cut> next"),
            (
                "{\"api_token\": \"abc\", \"n\": 1}",
                "{\"api_token\": \"<cut>\", \"n\": 1}",
            ),
            ("Authorization: Bearer abc.def", "Authorization: Bearer <cut>"),
            ("postgres://app:pw@db.local/x", "postgres://db.local/x"),
            ("Cookie: a=1; b=2", "Cookie: <cut>"),
            ("mail to ann@example.org failed", "mail to <email> failed"),
            ("session 9f86d081884c7d659a2feaa0c55ad015 lost", "session <cut> lost"),
            (
                "process 12 exited at 03:14:01, app \"blog\"",
                "process 12 exited at 03:14:01, app \"blog\"",
            ),
        ] {
            assert_eq!(clean(raw), cleaned);
        }
    }

    const LOG: &str = "\
2026/12/25 00:00:00 [info] 10#10 router started
2026/12/25 00:10:00 [alert] 10#10 app process 100 exited on signal 11
2026/12/25 03:00:00 [alert] 10#12 app process 101 exited on signal 11
2026/12/25 03:01:00 [error] 10#12 *7 connect() to 10.0.0.1:99 failed
Traceback (most recent call last):
  KeyError: 'x'
";

    #[test]
    fn lines_form_groups() {
        let groups = Log::parse(LOG, 60, false).groups();
        assert_eq!(groups["now"], "2026-12-25T03:02:00");
        assert_eq!(groups["lines"], 6);
        let list = groups["groups"].as_array().unwrap();
        assert_eq!(list.len(), 5);
        // New and bad first, then bad and known, then new output.
        assert_eq!(list[0]["pattern"], "connect() to <address>:<n> failed");
        assert_eq!(list[0]["change"], "new");
        assert_eq!(list[1]["pattern"], "app process <n> exited on signal 11");
        assert_eq!((&list[1]["count"], &list[1]["recent"]), (&2.into(), &1.into()));
        assert_eq!(list[1]["examples"][1]["text"], "app process 101 exited on signal 11");
        assert_eq!(list[4]["pattern"], "router started");
    }

    #[test]
    fn a_piece_is_the_lines_around_a_moment() {
        let log = Log::parse(LOG, 0, false);
        let piece = log.piece(parse_time("2026-12-25T03:00:30").unwrap(), 1);
        assert_eq!(piece["total"], 4);
        assert_eq!(piece["lines"][3]["level"], "output");
        assert_eq!(log.piece(0, 1)["total"], 0);
        assert_eq!(Log::parse("", 0, false).groups()["lines"], 0);
    }
}
