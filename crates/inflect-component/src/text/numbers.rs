// English number-to-words. Replaces the `n2words/en-US` dep the Node CLI
// pulls in (docs/milestone-4-plan.md §5). Matches n2words's
// `toCardinal(n, {and: true})` and `toOrdinal(n)` output modulo the two
// tweaks the JS `words()` helper always applies: hyphens become spaces,
// commas are dropped. This module simply never emits either.

/// Cardinal ("one hundred and one") with the JS n2words `and: true` rule:
/// "and" prefixes a group only when it's the last group AND has value
/// < 100. Within a hundreds group, "and" separates the hundreds from the
/// tens/ones ("two hundred and thirty four").
///
/// Handles 0 through 999,999,999,999 (billion-1). Panics beyond that;
/// no live caller in the Inflect pipeline ever produces a value that big.
pub fn to_cardinal(n: u64) -> String {
    if n == 0 {
        return "zero".to_string();
    }
    assert!(n < 1_000_000_000_000, "to_cardinal only handles values < 10^12");

    let billions = n / 1_000_000_000;
    let millions = (n / 1_000_000) % 1_000;
    let thousands = (n / 1_000) % 1_000;
    let ones = n % 1_000;

    let mut parts: Vec<String> = Vec::new();
    if billions > 0 {
        parts.push(group_words(billions));
        parts.push("billion".to_string());
    }
    if millions > 0 {
        parts.push(group_words(millions));
        parts.push("million".to_string());
    }
    if thousands > 0 {
        parts.push(group_words(thousands));
        parts.push("thousand".to_string());
    }
    if ones > 0 {
        let has_higher = billions > 0 || millions > 0 || thousands > 0;
        if has_higher && ones < 100 {
            parts.push("and".to_string());
        }
        parts.push(group_words(ones));
    }
    parts.join(" ")
}

/// Ordinal ("twenty first", "one hundredth"). Derived by converting the
/// cardinal to words, dropping any "and" separators, then rewriting the
/// last word as its ordinal form. Matches n2words's ordinal output for
/// n >= 1.
pub fn to_ordinal(n: u64) -> String {
    assert!(n >= 1, "to_ordinal only defined for n >= 1");
    let cardinal = to_cardinal(n);
    let words: Vec<&str> = cardinal
        .split_whitespace()
        .filter(|w| *w != "and")
        .collect();
    let (last, rest) = words.split_last().expect("cardinal produced no words");
    let mut out = Vec::with_capacity(words.len());
    out.extend(rest.iter().map(|s| s.to_string()));
    out.push(word_to_ordinal(last).to_string());
    out.join(" ")
}

/// Spells each ASCII digit in a string as a word, separated by single
/// spaces ("555" -> "five five five"). Non-digits are skipped. Matches
/// inference-nodejs/text.js:117-119.
pub fn digit_words(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_digit())
        .map(|c| to_cardinal(c.to_digit(10).unwrap() as u64))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Like `digit_words`, but any '0' that is not the first character of the
/// input becomes "oh" instead of "zero". Used for identifier-shaped runs
/// of digits (phone numbers, street numbers). Matches
/// inference-nodejs/text.js:121-128.
pub fn identifier_digits(text: &str) -> String {
    let mut out = Vec::new();
    for (idx, c) in text.chars().enumerate() {
        if !c.is_ascii_digit() {
            continue;
        }
        if c == '0' && idx > 0 {
            out.push("oh".to_string());
        } else {
            out.push(to_cardinal(c.to_digit(10).unwrap() as u64));
        }
    }
    out.join(" ")
}

fn group_words(n: u64) -> String {
    debug_assert!((1..=999).contains(&n));
    if n < 100 {
        return tens_ones(n);
    }
    let hundreds = n / 100;
    let rest = n % 100;
    if rest == 0 {
        return format!("{} hundred", ones_or_teens(hundreds));
    }
    format!("{} hundred and {}", ones_or_teens(hundreds), tens_ones(rest))
}

fn tens_ones(n: u64) -> String {
    debug_assert!((1..=99).contains(&n));
    if n < 20 {
        return ones_or_teens(n).to_string();
    }
    let tens = n / 10;
    let ones = n % 10;
    if ones == 0 {
        tens_word(tens).to_string()
    } else {
        format!("{} {}", tens_word(tens), ones_or_teens(ones))
    }
}

fn ones_or_teens(n: u64) -> &'static str {
    match n {
        1 => "one",
        2 => "two",
        3 => "three",
        4 => "four",
        5 => "five",
        6 => "six",
        7 => "seven",
        8 => "eight",
        9 => "nine",
        10 => "ten",
        11 => "eleven",
        12 => "twelve",
        13 => "thirteen",
        14 => "fourteen",
        15 => "fifteen",
        16 => "sixteen",
        17 => "seventeen",
        18 => "eighteen",
        19 => "nineteen",
        _ => unreachable!("ones_or_teens called with {}", n),
    }
}

fn tens_word(n: u64) -> &'static str {
    match n {
        2 => "twenty",
        3 => "thirty",
        4 => "forty",
        5 => "fifty",
        6 => "sixty",
        7 => "seventy",
        8 => "eighty",
        9 => "ninety",
        _ => unreachable!("tens_word called with {}", n),
    }
}

fn word_to_ordinal(w: &str) -> &'static str {
    match w {
        "one" => "first",
        "two" => "second",
        "three" => "third",
        "four" => "fourth",
        "five" => "fifth",
        "six" => "sixth",
        "seven" => "seventh",
        "eight" => "eighth",
        "nine" => "ninth",
        "ten" => "tenth",
        "eleven" => "eleventh",
        "twelve" => "twelfth",
        "thirteen" => "thirteenth",
        "fourteen" => "fourteenth",
        "fifteen" => "fifteenth",
        "sixteen" => "sixteenth",
        "seventeen" => "seventeenth",
        "eighteen" => "eighteenth",
        "nineteen" => "nineteenth",
        "twenty" => "twentieth",
        "thirty" => "thirtieth",
        "forty" => "fortieth",
        "fifty" => "fiftieth",
        "sixty" => "sixtieth",
        "seventy" => "seventieth",
        "eighty" => "eightieth",
        "ninety" => "ninetieth",
        "hundred" => "hundredth",
        "thousand" => "thousandth",
        "million" => "millionth",
        "billion" => "billionth",
        _ => panic!("word_to_ordinal: no ordinal for {:?}", w),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Golden vectors captured from n2words/en-US via
    // scratchpad/dump-golden.js.
    const CARDINALS: &[(u64, &str)] = &[
        (0, "zero"),
        (1, "one"),
        (5, "five"),
        (10, "ten"),
        (12, "twelve"),
        (19, "nineteen"),
        (20, "twenty"),
        (21, "twenty one"),
        (42, "forty two"),
        (99, "ninety nine"),
        (100, "one hundred"),
        (101, "one hundred and one"),
        (105, "one hundred and five"),
        (200, "two hundred"),
        (999, "nine hundred and ninety nine"),
        (1000, "one thousand"),
        (1001, "one thousand and one"),
        (1234, "one thousand two hundred and thirty four"),
        (2026, "two thousand and twenty six"),
        (10000, "ten thousand"),
        (12345, "twelve thousand three hundred and forty five"),
        (100000, "one hundred thousand"),
        (999999, "nine hundred and ninety nine thousand nine hundred and ninety nine"),
        (1000000, "one million"),
        (1234567, "one million two hundred and thirty four thousand five hundred and sixty seven"),
    ];

    const ORDINALS: &[(u64, &str)] = &[
        (1, "first"),
        (2, "second"),
        (3, "third"),
        (4, "fourth"),
        (5, "fifth"),
        (10, "tenth"),
        (11, "eleventh"),
        (20, "twentieth"),
        (21, "twenty first"),
        (22, "twenty second"),
        (23, "twenty third"),
        (31, "thirty first"),
        (100, "one hundredth"),
        (101, "one hundred first"),
        (1000, "one thousandth"),
    ];

    #[test]
    fn cardinal_matches_n2words() {
        for (n, expected) in CARDINALS {
            assert_eq!(&to_cardinal(*n), expected, "cardinal({})", n);
        }
    }

    #[test]
    fn ordinal_matches_n2words() {
        for (n, expected) in ORDINALS {
            assert_eq!(&to_ordinal(*n), expected, "ordinal({})", n);
        }
    }

    #[test]
    fn digit_words_spells_digits_with_spaces() {
        assert_eq!(digit_words("555"), "five five five");
        assert_eq!(digit_words("1234"), "one two three four");
        assert_eq!(digit_words("no-9-digit"), "nine");
    }

    #[test]
    fn identifier_digits_says_oh_for_non_leading_zero() {
        assert_eq!(identifier_digits("0"), "zero");     // leading 0 stays as "zero"
        assert_eq!(identifier_digits("100"), "one oh oh");
        assert_eq!(identifier_digits("305"), "three oh five");
        assert_eq!(identifier_digits("A0B"), "oh");     // non-digits skipped; 0 not first
    }
}
