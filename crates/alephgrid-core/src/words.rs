//! Numbers and counts in messages for people.

/// `1234567` as `1,234,567`.
pub fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// `1 row`, `2,500 rows`.
pub fn counted(n: u64, what: &str) -> String {
    format!("{} {what}{}", grouped(n), if n == 1 { "" } else { "s" })
}

/// `one` for a count of 1, else `many`: `is` or `are`, `it` or `them`.
pub fn either<'a>(n: u64, one: &'a str, many: &'a str) -> &'a str {
    if n == 1 { one } else { many }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_read_as_people_write_them() {
        assert_eq!([0, 999, 1_000, 62_499, 1_000_000].map(grouped), ["0", "999", "1,000", "62,499", "1,000,000"]);
        assert_eq!([0, 1, 2, 2_500].map(|n| counted(n, "row")), ["0 rows", "1 row", "2 rows", "2,500 rows"]);
        assert_eq!((either(1, "is", "are"), either(0, "is", "are")), ("is", "are"));
    }
}
