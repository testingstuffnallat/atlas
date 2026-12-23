//! Shared user-facing formatting: counts, plurals, sizes, durations, power,
//! and display-only name clean-ups. Imported data is never changed here;
//! these helpers only shape strings at the point they are shown.

/// Integer types accepted by the count helpers.
pub trait Count: Copy {
    fn as_i128(self) -> i128;
}
macro_rules! count_impl {
    ($($type:ty),+) => {$(
        impl Count for $type {
            fn as_i128(self) -> i128 {
                self as i128
            }
        }
    )+};
}
count_impl!(u8, u16, u32, u64, usize, i8, i16, i32, i64, isize, i128);

/// Integer with thousands separators, e.g. `1,288,139`.
pub fn grouped(value: impl Count) -> String {
    let value = value.as_i128();
    let digits = value.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if value < 0 {
        out.push('-');
    }
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// `1 file` / `2 files`, with the count grouped.
pub fn plural(count: impl Count, singular: &str, plural: &str) -> String {
    let count = count.as_i128();
    format!(
        "{} {}",
        grouped(count),
        if count == 1 { singular } else { plural }
    )
}

/// Quantity suffix used after an item name: `Titanium × 4`.
pub fn quantity(name: &str, count: impl Count) -> String {
    format!("{name} × {}", grouped(count))
}

/// Bare quantity: `× 4`.
pub fn times(count: impl Count) -> String {
    format!("× {}", grouped(count))
}

/// Checklist quantity after top-down deduction: the plain total while
/// nothing is deducted, otherwise what is left of it, e.g.
/// `Titanium × 2 remaining of × 5` (and `× 0 remaining of × 5` struck
/// through when a checked item above covered the whole count).
pub fn remaining_quantity(name: &str, remaining: impl Count, total: impl Count) -> String {
    let (remaining, total) = (remaining.as_i128(), total.as_i128());
    if remaining == total {
        quantity(name, total)
    } else {
        format!(
            "{name} × {} remaining of × {}",
            grouped(remaining),
            grouped(total)
        )
    }
}

/// Bare form of [`remaining_quantity`] for rows that show the name
/// separately: `× 5`, or `× 2 remaining of × 5` once deducted.
pub fn remaining_times(remaining: impl Count, total: impl Count) -> String {
    let (remaining, total) = (remaining.as_i128(), total.as_i128());
    if remaining == total {
        times(total)
    } else {
        format!("× {} remaining of × {}", grouped(remaining), grouped(total))
    }
}

/// Hover text for a checklist row, explaining top-down deduction: a row
/// at zero only because a checked item above it covered its count cannot
/// be restored from the row itself.
pub fn checkoff_hover(explicit: bool, complete: bool) -> &'static str {
    if explicit {
        "Checked off. Uncheck to remove this mark; anything covered by a checked item above stays deducted."
    } else if complete {
        "Covered by a checked item above it. Uncheck that item to restore this count."
    } else {
        "Check off to deduct this item and the ingredients it needs. Shared ingredients keep the count other items still need, and checking ingredients never checks the item above them."
    }
}

/// File/data size: `512 B`, `1.5 KB`, `2.0 MB`, `1.2 GB`.
pub fn size_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Binary size with IEC units: `512 B`, `1.5 KiB`, `12.0 MiB`.
/// Used where the value is a measured memory/disk quantity and the
/// distinction from decimal units matters.
pub fn size_bytes_binary(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Size from an estimated byte count, for planning ranges.
pub fn size_estimate(bytes: impl Into<f64>) -> String {
    let bytes = bytes.into();
    if bytes >= 1_073_741_824.0 {
        format!("{:.1} GB", bytes / 1_073_741_824.0)
    } else {
        format!("{:.0} MB", (bytes / 1_048_576.0).max(1.0))
    }
}

fn trimmed(value: f64) -> String {
    let text = format!("{value:.1}");
    text.strip_suffix(".0").unwrap_or(&text).to_owned()
}

/// Spelled-out duration: `45 seconds`, `1 minute`, `2.5 minutes`, `1 hour`.
pub fn duration_seconds(seconds: impl Into<f64>) -> String {
    let seconds = seconds.into();
    let seconds = seconds.max(0.0);
    if seconds >= 3600.0 {
        let hours = seconds / 3600.0;
        format!(
            "{} {}",
            trimmed(hours),
            if (hours - 1.0).abs() < f64::EPSILON {
                "hour"
            } else {
                "hours"
            }
        )
    } else if seconds >= 60.0 {
        let minutes = seconds / 60.0;
        format!(
            "{} {}",
            trimmed(minutes),
            if (minutes - 1.0).abs() < f64::EPSILON {
                "minute"
            } else {
                "minutes"
            }
        )
    } else {
        let whole = seconds.round() as i128;
        plural(whole, "second", "seconds")
    }
}

/// Optional spelled-out duration, em dash when unknown.
pub fn duration_optional(seconds: Option<f64>) -> String {
    seconds.map(duration_seconds).unwrap_or_else(|| "—".into())
}

/// Elapsed clock for log prefixes: `[00:03:24]`.
pub fn elapsed_clock(elapsed: std::time::Duration) -> String {
    let total = elapsed.as_secs();
    format!(
        "[{:02}:{:02}:{:02}]",
        total / 3600,
        total % 3600 / 60,
        total % 60
    )
}

/// Compact duration for estimates and clocks: `45s`, `2m 5s`, `1h 2m`.
pub fn duration_short(seconds: impl Into<f64>) -> String {
    let seconds = seconds.into();
    let seconds = seconds.max(0.0).ceil() as u64;
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {}m", seconds / 3600, seconds % 3600 / 60)
    }
}

/// Stored energy: `250 power`.
pub fn power(value: impl Into<f64>) -> String {
    let value = value.into();
    format!("{value:.0} power")
}

/// Energy rate: `1.25 power/s`.
pub fn power_rate(value: impl Into<f64>) -> String {
    let value = value.into();
    format!("{value:.2} power/s")
}

/// Signed energy rate, for balances: `+1.25 power/s`.
pub fn power_rate_signed(value: impl Into<f64>) -> String {
    let value = value.into();
    format!("{value:+.2} power/s")
}

/// Display title for an event: space out raw numbered suffixes such as
/// `Emperor Log2` and `Contact1`.
pub fn event_title(title: &str) -> String {
    for word in ["Log", "Contact"] {
        if let Some(index) = title.rfind(word) {
            let (head, tail) = title.split_at(index + word.len());
            let boundary = index == 0 || title[..index].ends_with(' ');
            if boundary && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
                return format!("{head} {tail}");
            }
        }
    }
    track_label(title)
}

fn normalised_event_text(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
        .trim_matches(|c| matches!(c, ' ' | '.' | '!' | '?'))
        .to_owned()
}

fn event_fallback_title(id: &str) -> String {
    let text = id
        .strip_prefix("world:")
        .unwrap_or(id)
        .strip_prefix("Log_")
        .unwrap_or_else(|| id.strip_prefix("world:").unwrap_or(id))
        .replace('_', " ");
    let mut out = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (index, ch) in chars.iter().enumerate() {
        if index > 0 && ch.is_uppercase() {
            let previous = chars[index - 1];
            let next_is_lower = chars.get(index + 1).is_some_and(|c| c.is_lowercase());
            if previous.is_lowercase()
                || previous.is_ascii_digit()
                || (previous.is_uppercase() && next_is_lower)
            {
                out.push(' ');
            }
        }
        out.push(*ch);
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.is_empty() {
        id.to_owned()
    } else {
        event_title(&out)
    }
}

/// Concise display title for an imported event.
///
/// Some Below Zero `Log_<goal>` localization values contain the
/// full call transcript rather than a heading, and older imports
/// therefore stored dialogue in both `title` and `message`. Reject
/// multi-line, over-long or message-repeating titles and derive a
/// short name from the goal id instead. The full dialogue remains
/// in the message and in search; this only changes presentation,
/// so existing imports are fixed without a reimport.
pub fn event_display_title(id: &str, title: &str, message: &str) -> String {
    let (title, placeholder) = match title.trim().strip_suffix(" (Placeholder)") {
        Some(title) => (title, true),
        None => (title.trim(), false),
    };
    let normalised = normalised_event_text(title);
    let message_normalised = normalised_event_text(message);
    let concise = !title.is_empty()
        && !title.contains('\n')
        && title.chars().count() <= 96
        && title.split_whitespace().count() <= 14
        && normalised != message_normalised
        && !(normalised.chars().count() >= 24
            && !message_normalised.is_empty()
            && (message_normalised.contains(&normalised)
                || normalised.contains(&message_normalised)));
    let display = if concise {
        event_title(title)
    } else {
        event_fallback_title(id)
    };
    if placeholder {
        format!("{display} (Placeholder)")
    } else {
        display
    }
}

/// Title-case a label that arrived entirely lowercase (music track names
/// such as `lava background music`); leave mixed-case names untouched.
pub fn track_label(label: &str) -> String {
    if label.chars().any(char::is_uppercase) {
        return label.to_owned();
    }
    label
        .split([' ', '_'])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn split_camel(identifier: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for ch in identifier.chars() {
        if ch.is_uppercase() && previous_lower && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        previous_lower = ch.is_lowercase() || ch.is_ascii_digit();
        current.push(ch);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Friendly label for a raw script reference such as
/// `CreatureEgg.OnExamine` ("Examine creature egg"). Returns the text
/// unchanged when it contains no such reference; callers keep the raw
/// text available on hover when this changes anything.
pub fn friendly_script_refs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(dot) = rest.find('.') {
        let (before, after) = rest.split_at(dot);
        let after = &after[1..];
        let subject_len = before
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric())
            .map(char::len_utf8)
            .sum::<usize>();
        let method_len = after
            .chars()
            .take_while(|c| c.is_alphanumeric())
            .map(char::len_utf8)
            .sum::<usize>();
        let subject = &before[before.len() - subject_len..];
        let method = &after[..method_len];
        let is_reference = subject_len > 0
            && method_len > 0
            && subject.chars().next().is_some_and(char::is_uppercase)
            && method.chars().next().is_some_and(char::is_uppercase)
            && subject.chars().any(char::is_lowercase);
        if !is_reference {
            out.push_str(&rest[..dot + 1]);
            rest = after;
            continue;
        }
        out.push_str(&before[..before.len() - subject_len]);
        let subject_words = split_camel(subject)
            .iter()
            .map(|word| word.to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(action) = method.strip_prefix("On").filter(|a| !a.is_empty()) {
            let action_words = split_camel(action)
                .iter()
                .enumerate()
                .map(|(index, word)| {
                    if index == 0 {
                        word.clone()
                    } else {
                        word.to_lowercase()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
            out.push_str(&format!("{action_words} {subject_words}"));
        } else {
            let method_words = split_camel(method).join(" ");
            out.push_str(&format!("{subject_words}, {method_words}"));
        }
        rest = &after[method_len..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_group_and_pluralise() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(206_073), "206,073");
        assert_eq!(grouped(1_288_139_usize), "1,288,139");
        assert_eq!(grouped(-12_345), "-12,345");
        assert_eq!(plural(1, "file", "files"), "1 file");
        assert_eq!(plural(2, "file", "files"), "2 files");
        assert_eq!(quantity("Titanium", 4), "Titanium × 4");
        assert_eq!(times(1_000), "× 1,000");
        assert_eq!(remaining_quantity("Titanium", 5, 5), "Titanium × 5");
        assert_eq!(
            remaining_quantity("Titanium", 2, 5),
            "Titanium × 2 remaining of × 5"
        );
        assert_eq!(
            remaining_quantity("Titanium", 0, 5),
            "Titanium × 0 remaining of × 5"
        );
        assert_eq!(remaining_times(5, 5), "× 5");
        assert_eq!(remaining_times(2, 5), "× 2 remaining of × 5");
        assert!(checkoff_hover(false, true).contains("Uncheck that item"));
        assert!(checkoff_hover(true, true).contains("remove this mark"));
        assert!(checkoff_hover(false, false).contains("never checks"));
    }

    #[test]
    fn sizes_durations_and_power() {
        assert_eq!(size_bytes(512), "512 B");
        assert_eq!(size_bytes(1536), "1.5 KB");
        assert_eq!(size_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(duration_seconds(1.0), "1 second");
        assert_eq!(duration_seconds(45.0), "45 seconds");
        assert_eq!(duration_seconds(60.0), "1 minute");
        assert_eq!(duration_seconds(150.0), "2.5 minutes");
        assert_eq!(duration_seconds(3600.0), "1 hour");
        assert_eq!(duration_short(45.0), "45s");
        assert_eq!(duration_short(125.0), "2m 5s");
        assert_eq!(duration_short(3725.0), "1h 2m");
        assert_eq!(power(250.4), "250 power");
        assert_eq!(power_rate(1.25), "1.25 power/s");
        assert_eq!(power_rate_signed(-0.5), "-0.50 power/s");
    }

    #[test]
    fn display_names() {
        assert_eq!(event_title("Emperor Log2"), "Emperor Log 2");
        assert_eq!(event_title("Contact1"), "Contact 1");
        assert_eq!(
            event_title("Lifepod 5 distress call"),
            "Lifepod 5 distress call"
        );
        assert_eq!(
            event_display_title(
                "Call_Alan_PrecursorArtifact_found3",
                "First line of dialogue\nSecond line of dialogue",
                "First line of dialogue\nSecond line of dialogue",
            ),
            "Call Alan Precursor Artifact found3"
        );
        assert_eq!(
            event_display_title("RealLog", "A concise heading", "A much longer message"),
            "A concise heading"
        );
        assert_eq!(
            event_display_title(
                "Test_Radio1",
                "A very long dialogue title that repeats the whole message and keeps going with many more words than a heading should ever contain (Placeholder)",
                "A very long dialogue title that repeats the whole message and keeps going with many more words than a heading should ever contain",
            ),
            "Test Radio1 (Placeholder)"
        );
        assert_eq!(
            track_label("lava background music"),
            "Lava Background Music"
        );
        assert_eq!(track_label("Voice log"), "Voice log");
        assert_eq!(
            friendly_script_refs("Scan target: CreatureEgg.OnExamine."),
            "Scan target: Examine creature egg."
        );
        assert_eq!(friendly_script_refs("Plain sentence."), "Plain sentence.");
    }
}
