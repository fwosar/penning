use jiff::{Timestamp, ZonedDateTime};

/// Splits at spaces outside of double quotes. Inside them, two quotes stand for
/// one. Backslashes aren't special, because Windows paths are full of them.
pub fn split(text: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        match c {
            '"' if quoted && rest.next_if_eq(&'"').is_some() => {
                word.get_or_insert_default().push('"');
            }
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            c if c.is_whitespace() && !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    if quoted {
        return Err("a quote is not closed".into());
    }
    words.extend(word);
    Ok(words)
}

pub fn join<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    let quote = |word: &str| {
        if word.is_empty() || word.contains(|c: char| c.is_whitespace() || c == '"') {
            format!("\"{}\"", word.replace('"', "\"\""))
        } else {
            word.to_string()
        }
    };
    let words: Vec<_> = words.into_iter().map(quote).collect();
    words.join(" ")
}

pub fn day(seconds: i64, now: &ZonedDateTime) -> String {
    let Ok(time) = Timestamp::from_second(seconds) else {
        return String::new();
    };
    let day = time.to_zoned_datetime(now.time_zone().clone()).date();
    let today = now.date();
    let ago = (today - day).get_days();
    match ago {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => day.strftime("%A").to_string(),
        _ if day.year() == today.year() => day.strftime("%-d %b").to_string(),
        _ => day.strftime("%-d %b %Y").to_string(),
    }
}

pub fn duration(seconds: u64) -> String {
    match seconds / 60 {
        minutes @ ..60 => format!("{minutes} min"),
        minutes @ ..600 => format!("{} h {} min", minutes / 60, minutes % 60),
        minutes => format!("{} h", minutes / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_survive_being_written_and_read() {
        let words = [r"C:\a b\", "", "plain", r#"say "hi""#, r"\\server\x", "a=b"];
        assert_eq!(split(&join(words)).unwrap(), words);
        assert_eq!(
            split(r#"  -x "two words"  y"#).unwrap(),
            ["-x", "two words", "y"]
        );
        assert!(split("\"open").is_err());
        assert!(split(" ").unwrap().is_empty());
    }

    #[test]
    fn times_read_naturally() {
        let now: ZonedDateTime = "2026-12-26T01:00+01:00[+01:00]".parse().unwrap();
        let day = |time: &str| {
            let time: ZonedDateTime = format!("{time}+01:00[+01:00]").parse().unwrap();
            day(time.timestamp().as_second(), &now)
        };
        assert_eq!(day("2026-12-26T00:10"), "Today");
        assert_eq!(day("2026-12-25T23:50"), "Yesterday");
        assert_eq!(day("2026-12-20T12:00"), "Sunday");
        assert_eq!(day("2026-10-04T12:00"), "4 Oct");
        assert_eq!(day("2025-12-26T12:00"), "26 Dec 2025");
        assert_eq!(duration(59 * 60), "59 min");
        assert_eq!(duration(3 * 3600 + 120), "3 h 2 min");
        assert_eq!(duration(86 * 3600), "86 h");
    }
}
