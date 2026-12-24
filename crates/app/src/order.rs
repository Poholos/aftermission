//! The order files opened together go in: by name, with a number in a name
//! compared as a number, as a file manager lists them, so the letters the
//! logs get follow the folder.

use std::cmp::Ordering;
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};

/// `paths` in the order their logs open. The system hands over files
/// dropped or chosen together in an order of its own.
#[cfg(not(target_arch = "wasm32"))]
#[must_use]
pub fn by_name(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths.sort_by(|a, b| compare(a, b));
    paths
}

/// How `a` and `b` sort: folder by folder, then by name.
#[cfg(not(target_arch = "wasm32"))]
fn compare(a: &Path, b: &Path) -> Ordering {
    let parts = |path: &Path| -> Vec<String> {
        path.components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect()
    };
    let (a, b) = (parts(a), parts(b));
    a.iter()
        .zip(&b)
        .map(|(a, b)| names(a, b))
        .find(|order| order.is_ne())
        .unwrap_or_else(|| a.len().cmp(&b.len()))
}

/// How two names sort: `2.bin` before `10.bin`, and a capital as its small
/// letter. Names that differ in nothing else, such as `7.bin` and
/// `007.bin`, go by their characters, so the order never depends on the
/// one they came in. The browser gives a file's name and no folder.
#[must_use]
pub fn names(a: &str, b: &str) -> Ordering {
    let (mut rest_a, mut rest_b) = (a, b);
    loop {
        let (Some(char_a), Some(char_b)) = (rest_a.chars().next(), rest_b.chars().next()) else {
            return rest_a.len().cmp(&rest_b.len()).then_with(|| a.cmp(b));
        };
        let order = if char_a.is_ascii_digit() && char_b.is_ascii_digit() {
            let (number_a, number_b);
            (number_a, rest_a) = number(rest_a);
            (number_b, rest_b) = number(rest_b);
            // of two numbers without leading zeros the longer is larger
            number_a
                .len()
                .cmp(&number_b.len())
                .then_with(|| number_a.cmp(number_b))
        } else {
            rest_a = after_first(rest_a);
            rest_b = after_first(rest_b);
            char_a.to_lowercase().cmp(char_b.to_lowercase())
        };
        if order.is_ne() {
            return order;
        }
    }
}

/// `text` without its first character.
fn after_first(text: &str) -> &str {
    let mut chars = text.chars();
    chars.next();
    chars.as_str()
}

/// The digits `text` starts with, without leading zeros, and what follows
/// them. Kept as text: a name can hold more digits than any integer.
fn number(text: &str) -> (&str, &str) {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, rest) = text.split_at(end);
    (digits.trim_start_matches('0'), rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_in_a_name_sort_as_numbers_whatever_order_they_come_in() {
        let sorted = [
            "",
            "00000002.BIN",
            "3.bin",
            "007.bin",
            "7.bin",
            "10.bin",
            "99999999999999999999998.bin",
            "99999999999999999999999.bin",
            "flight",
            "Flight.bin",
            "flight2.bin",
            "Flight10.bin",
            "flight10b.bin",
            "\u{e9}tude.bin",
        ];
        for (i, a) in sorted.iter().enumerate() {
            for (j, b) in sorted.iter().enumerate() {
                assert_eq!(names(a, b), i.cmp(&j), "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn a_folder_goes_before_the_name_and_sorts_the_same_way() {
        let path = |parts: &[&str]| parts.iter().collect::<PathBuf>();
        let sorted = [
            path(&["logs", "v2"]),
            path(&["logs", "v2", "9.bin"]),
            path(&["logs", "v2", "10.bin"]),
            path(&["logs", "v10", "1.bin"]),
        ];
        let shuffled = [3, 1, 0, 2].map(|i| sorted[i].clone());
        assert_eq!(by_name(shuffled.to_vec()), sorted);
    }
}
