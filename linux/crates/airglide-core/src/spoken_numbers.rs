//! `SpokenNumbers.swift`: numbers, sums, charts and Calculator keys the way a speech recognizer writes
//! them, answered with no model.

use crate::re;
use crate::text::CommandPhrase;
use crate::tools::calculator::{self, Ratio};
use crate::tools::{DesktopCommand, DesktopCommandKind};

/// Numbers the way a speech recognizer writes them: as digits, such as "84", "2.5" or "1,000", or as
/// words, such as "eighty four", "twenty-three" or "one hundred and five".
pub enum SpokenNumbers {}

const UNITS: [&str; 10] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
];
const TEENS: [&str; 10] = [
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 8] = [
    "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];

fn units(word: &str) -> Option<i64> {
    UNITS.iter().position(|w| *w == word).map(|i| i as i64)
}
fn teens(word: &str) -> Option<i64> {
    TEENS.iter().position(|w| *w == word).map(|i| i as i64 + 10)
}
fn tens(word: &str) -> Option<i64> {
    TENS.iter()
        .position(|w| *w == word)
        .map(|i| i as i64 * 10 + 20)
}

/// Whole numbers up to a trillion, the most a spoken number may be.
fn trillion() -> Ratio {
    Ratio::new(1_000_000_000_000, 1).unwrap_or_else(|| unreachable!())
}

fn whole(value: i64) -> Ratio {
    Ratio::new(i128::from(value), 1).unwrap_or_else(|| unreachable!())
}

#[derive(Clone, Copy, PartialEq)]
enum Last {
    None,
    Ones,
    Teen,
    Tens,
    Hundred,
    Thousand,
}

impl SpokenNumbers {
    /// The words of a request as compared: lower case, words joined by a hyphen apart, and a comma its
    /// own word unless it groups the digits of one number, as in "1,000". A period, colon or question
    /// mark that ends a word goes.
    pub fn tokens(text: &str) -> Vec<String> {
        let lower = text.to_lowercase().replace('’', "'");
        let lower = re!(r"([a-z])-([a-z])").replace_all(&lower, "$1 $2");
        // The regex crate has no look-around: group commas sit between a digit and three digits that
        // end the number.
        let lower = re!(r"(\d),(\d{3})(\D|$)").replace_all(&lower, "$1$2$3");
        let lower = re!(r"(\d),(\d{3})(\D|$)").replace_all(&lower, "$1$2$3");
        let spaced = lower.replace(',', " , ");
        spaced
            .split_whitespace()
            .filter_map(|raw| {
                let mut word = raw.to_string();
                while word.chars().count() > 1 && word.ends_with(['.', '?', '!', ':', ';']) {
                    word.pop();
                }
                if word.chars().count() > 1 && word.starts_with(['"', '“', '(']) {
                    word.remove(0);
                }
                if word.chars().count() > 1 && word.ends_with(['"', '”', ')']) {
                    word.pop();
                }
                (!word.is_empty()).then_some(word)
            })
            .collect()
    }

    /// True for a word that can be part of a number: digits, a number word, or "hundred" and "thousand".
    pub fn is_number_word(word: &str) -> bool {
        Self::numeral(word).is_some()
            || units(word).is_some()
            || teens(word).is_some()
            || tens(word).is_some()
            || word == "hundred"
            || word == "thousand"
    }

    /// A number written in digits, such as "84" or "2.5".
    pub fn numeral(word: &str) -> Option<Ratio> {
        let c = re!(r"^([0-9]{1,13})(?:\.([0-9]{1,6}))?$").captures(word)?;
        let fraction = c.get(2).map_or("", |m| m.as_str());
        let digits: i128 = format!("{}{fraction}", &c[1]).parse().ok()?;
        Ratio::new(digits, 10i128.pow(fraction.len() as u32))
    }

    /// The numbers the words say, in order, or `None` when a word is no number and no separator. Words
    /// that make one number are read as one: "twenty three" is 23 and "one hundred and five" is 105.
    /// Others are read one by one, so "four eight" is 4 and 8. A comma, or an "and" that no hundred or
    /// thousand comes before, separates numbers.
    pub fn numbers(words: &[String]) -> Option<Vec<Ratio>> {
        let mut found = vec![];
        let (mut total, mut group, mut last) = (0i64, 0i64, Last::None);
        let flush = |found: &mut Vec<Ratio>, total: &mut i64, group: &mut i64, last: &mut Last| {
            if *last != Last::None {
                found.push(whole(*total + *group));
            }
            (*total, *group, *last) = (0, 0, Last::None);
        };
        let mut index = 0;
        while index < words.len() {
            let word = words[index].as_str();
            index += 1;
            if word == "," || word == "then" {
                flush(&mut found, &mut total, &mut group, &mut last);
            } else if word == "and" {
                if last != Last::Hundred && last != Last::Thousand {
                    flush(&mut found, &mut total, &mut group, &mut last);
                }
            } else if word == "a"
                && words
                    .get(index)
                    .is_some_and(|next| next == "hundred" || next == "thousand")
                && last == Last::None
            {
                group = 1;
                last = Last::Ones;
            } else if let Some(value) = Self::numeral(word) {
                flush(&mut found, &mut total, &mut group, &mut last);
                found.push(value);
            } else if let Some((value, kind)) = units(word)
                .map(|v| (v, Last::Ones))
                .or_else(|| teens(word).map(|v| (v, Last::Teen)))
                .or_else(|| tens(word).map(|v| (v, Last::Tens)))
            {
                match last {
                    Last::Tens if kind == Last::Ones => {
                        group += value;
                        last = kind;
                    }
                    Last::Hundred => {
                        group += value;
                        last = kind;
                    }
                    Last::Thousand => {
                        group = value;
                        last = kind;
                    }
                    _ => {
                        flush(&mut found, &mut total, &mut group, &mut last);
                        group = value;
                        last = kind;
                    }
                }
            } else if word == "hundred" {
                if !matches!(last, Last::Ones | Last::Teen) || group >= 100 {
                    return None;
                }
                group *= 100;
                last = Last::Hundred;
            } else if word == "thousand" {
                if !matches!(last, Last::Ones | Last::Teen | Last::Tens | Last::Hundred)
                    || total != 0
                {
                    return None;
                }
                total = group * 1000;
                group = 0;
                last = Last::Thousand;
            } else {
                return None;
            }
        }
        flush(&mut found, &mut total, &mut group, &mut last);
        Some(found)
    }

    /// The words without a polite or filler start, such as "um,", "please" or "can you", and without the
    /// closers they end on, such as "please" or "thanks". The words are lower case.
    pub fn core(text: &str) -> Vec<String> {
        let mut words = Self::tokens(&CommandPhrase::dropping_closers(text, &[], false));
        let leads: [&[&str]; 13] = [
            &["um"],
            &["uh"],
            &["hmm"],
            &["so"],
            &["ok"],
            &["okay"],
            &["hey", "airglide"],
            &["airglide"],
            &["please"],
            &["can", "you"],
            &["could", "you"],
            &["would", "you"],
            &[","],
        ];
        let mut changed = true;
        while changed {
            changed = false;
            for lead in leads {
                if words.len() > lead.len() && words.iter().zip(lead).all(|(w, l)| w == l) {
                    words.drain(..lead.len());
                    changed = true;
                }
            }
        }
        words
    }
}

/// True when `words` starts with `prefix` at `index`.
fn at(words: &[String], index: usize, prefix: &[&str]) -> bool {
    index + prefix.len() <= words.len() && words[index..].iter().zip(prefix).all(|(w, p)| w == p)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Operation {
    Add,
    Subtract,
    Multiply,
    Divide,
}

impl Operation {
    fn spoken(self) -> &'static str {
        match self {
            Self::Add => "plus",
            Self::Subtract => "minus",
            Self::Multiply => "times",
            Self::Divide => "divided by",
        }
    }

    fn sign(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Subtract => "-",
            Self::Multiply => "*",
            Self::Divide => "/",
        }
    }
}

const OPERATIONS: [(&[&str], Operation); 14] = [
    (&["multiplied", "by"], Operation::Multiply),
    (&["divided", "by"], Operation::Divide),
    (&["plus"], Operation::Add),
    (&["+"], Operation::Add),
    (&["minus"], Operation::Subtract),
    (&["-"], Operation::Subtract),
    (&["−"], Operation::Subtract),
    (&["times"], Operation::Multiply),
    (&["x"], Operation::Multiply),
    (&["×"], Operation::Multiply),
    (&["*"], Operation::Multiply),
    (&["over"], Operation::Divide),
    (&["/"], Operation::Divide),
    (&["÷"], Operation::Divide),
];

const QUESTIONS: [&[&str]; 8] = [
    &["tell", "me"],
    &["what", "is"],
    &["what's"],
    &["whats"],
    &["how", "much", "is"],
    &["calculate"],
    &["compute"],
    &["work", "out"],
];

/// A request that is a sum and nothing else, in spoken or written words: "what is 84 times 36", "what's
/// 12 plus 30", "84 x 36", "two plus two", "10 divided by 4" or "15 percent of 80". It is answered here,
/// exactly, in a short sentence that reads well aloud. Words that are not purely a sum are no sum, so
/// they go on as before.
pub enum SpokenSum {}

/// `SpokenSum.Calculation`: a sum said as a command, such as "add 2 and 2": what is said back, and what
/// Calculator is given when it is in front. The expression is `None` when Calculator cannot take it: a
/// decimal, a division by zero or a long sum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calculation {
    pub expression: Option<String>,
    pub answer: String,
}

impl SpokenSum {
    /// The answer, such as "84 times 36 is 3024", or `None` when the words are not a sum alone.
    pub fn answer(request: &str) -> Option<String> {
        let spaced = re!(r"(\d)\s*([x×*/÷+−-])\s*(\d)").replace_all(request, "$1 $2 $3");
        let spaced = re!(r"(\d)\s*([x×*/÷+−-])\s*(\d)").replace_all(&spaced, "$1 $2 $3");
        let spaced = re!(r"(\d)%").replace_all(&spaced, "$1 percent");
        let mut words = SpokenNumbers::core(&spaced);
        while let Some(question) = QUESTIONS
            .iter()
            .find(|q| words.len() > q.len() && at(&words, 0, q))
        {
            words.drain(..question.len());
        }
        if words.is_empty() || words.len() > 30 || words.last().is_some_and(|w| w == "and") {
            return None;
        }
        // "15 percent of 80": "of" in any other place makes no sum.
        if let Some(of) = words.iter().position(|w| w == "of") {
            let rate_end = if of >= 1 && words[of - 1] == "percent" {
                of - 1
            } else if of >= 2 && words[of - 2] == "per" && words[of - 1] == "cent" {
                of - 2
            } else {
                return None;
            };
            let rate = one(&words[..rate_end])?;
            let base = one(&words[of + 1..])?;
            let result = rate.checked_mul(base)?.checked_div(whole(100))?;
            return Some(format!(
                "{} percent of {} is {}",
                rate.text(),
                base.text(),
                said(result)
            ));
        }
        let (mut operands, mut operators, mut part) = (vec![], vec![], vec![]);
        let mut index = 0;
        while index < words.len() {
            if let Some((phrase, operation)) = OPERATIONS.iter().find(|(p, _)| at(&words, index, p))
            {
                operands.push(one(&part)?);
                operators.push(*operation);
                part.clear();
                index += phrase.len();
            } else {
                part.push(words[index].clone());
                index += 1;
            }
        }
        if operators.is_empty() || operators.len() > 8 {
            return None;
        }
        operands.push(one(&part)?);
        Some(spoken(&operands, &operators))
    }

    /// "Add 2 and 2", "add 2 to 2", "add 2 plus 2", "add 12, 7 and 30", "subtract 3 from 10", "multiply 6
    /// by 7", "multiply 6 and 7" or "divide 10 by 2", with numbers only, in digits or words. `None` for
    /// anything else, such as "add milk and eggs to my list" or "add 2 and 2 to the chart".
    pub fn command(request: &str) -> Option<Calculation> {
        let words = SpokenNumbers::core(request);
        if words.len() < 3 || words.len() > 30 {
            return None;
        }
        let rest = &words[1..];
        // The words on each side of a word said once.
        let sides = |word: &str| -> Option<(Ratio, Ratio)> {
            let index = rest.iter().position(|w| w == word)?;
            if rest.iter().rposition(|w| w == word) != Some(index) {
                return None;
            }
            Some((one(&rest[..index])?, one(&rest[index + 1..])?))
        };
        // Two or more numbers said as a list, as "12, 7 and 30".
        let list = || -> Option<Vec<Ratio>> {
            let numbers = SpokenNumbers::numbers(rest)?;
            ((2..=9).contains(&numbers.len()) && numbers.iter().all(|n| n.at_most(trillion())))
                .then_some(numbers)
        };
        let has = |word: &str| rest.iter().any(|w| w == word);
        let (operation, operands) = match words[0].as_str() {
            "add" if has("to") => sides("to").map(|(a, b)| (Operation::Add, vec![a, b]))?,
            "add" if has("plus") => sides("plus").map(|(a, b)| (Operation::Add, vec![a, b]))?,
            "add" => (Operation::Add, list()?),
            "subtract" => sides("from").map(|(a, b)| (Operation::Subtract, vec![b, a]))?,
            "multiply" => match sides("by").or_else(|| sides("times")) {
                Some((a, b)) => (Operation::Multiply, vec![a, b]),
                None if !has("by") && !has("times") => (Operation::Multiply, list()?),
                None => return None,
            },
            "divide" => sides("by").map(|(a, b)| (Operation::Divide, vec![a, b]))?,
            _ => return None,
        };
        let operators = vec![operation; operands.len() - 1];
        let expression = operands
            .iter()
            .map(|o| o.text())
            .collect::<Vec<_>>()
            .join(operation.sign());
        let enterable = operands.iter().all(|o| o.is_whole())
            && evaluate(&operands, &operators).is_some()
            && calculator::expression(&expression).is_ok();
        Some(Calculation {
            expression: enterable.then_some(expression),
            answer: spoken(&operands, &operators),
        })
    }
}

/// The sum and its result as said, as "2 plus 2 is 4".
fn spoken(operands: &[Ratio], operators: &[Operation]) -> String {
    let Some(result) = evaluate(operands, operators) else {
        return "Dividing by zero has no answer.".into();
    };
    let mut sentence = operands[0].text();
    for (operation, value) in operators.iter().zip(&operands[1..]) {
        sentence += &format!(" {} {}", operation.spoken(), value.text());
    }
    format!("{sentence} is {}", said(result))
}

/// The one number the words say, or `None` when they say none or several.
fn one(words: &[String]) -> Option<Ratio> {
    if words.is_empty() {
        return None;
    }
    match SpokenNumbers::numbers(words)?.as_slice() {
        [value] if value.at_most(trillion()) => Some(*value),
        _ => None,
    }
}

/// The sum with times and divided by first, as on a calculator. `None` when it divides by zero.
fn evaluate(operands: &[Ratio], operators: &[Operation]) -> Option<Ratio> {
    let mut total = whole(0);
    let mut term = operands[0];
    for (operation, value) in operators.iter().zip(&operands[1..]) {
        match operation {
            Operation::Multiply => term = term.checked_mul(*value)?,
            Operation::Divide if value.is_zero() => return None,
            Operation::Divide => term = term.checked_div(*value)?,
            Operation::Add => {
                total = total.checked_add(term)?;
                term = *value;
            }
            Operation::Subtract => {
                total = total.checked_add(term)?;
                term = value.negated();
            }
        }
    }
    total.checked_add(term)
}

/// The result as said: exact up to six decimal places, else "about" and four places.
fn said(value: Ratio) -> String {
    match (value.rounded(6), value.rounded(4)) {
        (Some(exact), _) if exact == value => value.text(),
        (_, Some(rounded)) => format!("about {}", rounded.text()),
        _ => value.text(),
    }
}

/// A chart of spoken numbers: "make a bar chart of 4, 8, 15, 16 and 23", "draw a pie chart of 30 and
/// 70", or with a label before each number, "make a bar chart of Monday 40 Tuesday 90". Without labels
/// the bars are numbered 1 to n.
pub enum SpokenChart {}

impl SpokenChart {
    /// The chart command, or `None` when the words are not two to eight numbers, each with or without a
    /// label.
    pub fn command(request: &str) -> Option<DesktopCommand> {
        let words = SpokenNumbers::core(request);
        if words.len() < 6
            || words.len() > 60
            || !["make", "draw", "create", "plot", "show", "give"].contains(&words[0].as_str())
        {
            return None;
        }
        let mut index = 1;
        if words.get(index).is_some_and(|w| w == "me") {
            index += 1;
        }
        if !words.get(index).is_some_and(|w| w == "a" || w == "an") {
            return None;
        }
        index += 1;
        let mut kind = DesktopCommandKind::Bar;
        match words.get(index).map(String::as_str) {
            Some("bar") => index += 1,
            Some("pie" | "pi") => {
                kind = DesktopCommandKind::Pie;
                index += 1;
            }
            Some("donut" | "doughnut") => {
                kind = DesktopCommandKind::Donut;
                index += 1;
            }
            _ => {}
        }
        if index + 1 >= words.len()
            || !["chart", "graph"].contains(&words[index].as_str())
            || !["of", "for", "with", "showing"].contains(&words[index + 1].as_str())
        {
            return None;
        }
        // Runs of number words and runs of other words, in order. Separators belong to the numbers.
        let mut runs: Vec<(bool, Vec<String>)> = vec![];
        for word in &words[index + 2..] {
            let number =
                SpokenNumbers::is_number_word(word) || [",", "and", "a"].contains(&word.as_str());
            match runs.last_mut() {
                Some((kind, run)) if *kind == number => run.push(word.clone()),
                _ => runs.push((number, vec![word.clone()])),
            }
        }
        let (mut labels, mut values) = (vec![], vec![]);
        if let [(true, run)] = runs.as_slice() {
            values = SpokenNumbers::numbers(run)?;
            labels = (1..=values.len()).map(|i| i.to_string()).collect();
        } else {
            if !runs.len().is_multiple_of(2) {
                return None;
            }
            for pair in runs.chunks(2) {
                let [(false, label), (true, number)] = pair else {
                    return None;
                };
                if label.len() > 3
                    || !label
                        .iter()
                        .all(|w| w.chars().all(|c| c.is_alphabetic() || c == '\''))
                {
                    return None;
                }
                let [value] = SpokenNumbers::numbers(number)?[..] else {
                    return None;
                };
                labels.push(
                    label
                        .iter()
                        .map(|w| {
                            let mut chars = w.chars();
                            chars
                                .next()
                                .map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
                        })
                        .collect::<Vec<_>>()
                        .join(" "),
                );
                values.push(value);
            }
        }
        if !(2..=8).contains(&values.len())
            || !values
                .iter()
                .all(|v| !v.is_negative() && v.at_most(trillion()))
            || values.iter().all(|v| v.is_zero())
        {
            return None;
        }
        let named: Vec<String> = if runs.len() == 1 {
            values.iter().map(|v| v.text()).collect()
        } else {
            labels.clone()
        };
        let (last, rest) = named.split_last()?;
        Some(DesktopCommand {
            title: Some(format!("{} and {last}", rest.join(", "))),
            labels: Some(labels),
            values: Some(
                values
                    .iter()
                    .map(|v| v.text().parse().unwrap_or_default())
                    .collect(),
            ),
            ..DesktopCommand::new(kind)
        })
    }
}

/// Keys to press in Calculator, as "press 7, 8, 9", "press seven eight nine" or "enter 2 plus 2 equals"
/// say them.
pub enum CalculatorKeys {}

const SIGNS: [(&[&str], char); 15] = [
    (&["multiplied", "by"], '*'),
    (&["divided", "by"], '/'),
    (&["plus"], '+'),
    (&["+"], '+'),
    (&["minus"], '-'),
    (&["-"], '-'),
    (&["times"], '*'),
    (&["x"], '*'),
    (&["×"], '*'),
    (&["*"], '*'),
    (&["/"], '/'),
    (&["÷"], '/'),
    (&["equals"], '='),
    (&["equal"], '='),
    (&["="], '='),
];

/// Desktop IDs of the calculators Airglide presses keys in (`Calculator.bundle`): GNOME Calculator,
/// Qalculate!, KCalc and Galculator, lower-cased.
pub const CALCULATOR_APPS: [&str; 8] = [
    "org.gnome.calculator",
    "gnome-calculator",
    "qalculate-gtk",
    "qalculate-qt",
    "io.github.qalculate.qalculate-qt",
    "org.kde.kcalc",
    "kcalc",
    "galculator",
];

/// True when the app ID names one of [`CALCULATOR_APPS`].
pub fn is_calculator(app_id: Option<&str>) -> bool {
    app_id.is_some_and(|id| CALCULATOR_APPS.contains(&id.to_lowercase().as_str()))
}

impl CalculatorKeys {
    /// The keys a "press", "enter", "hit", "tap" or "type" request names, in Calculator's own signs, such
    /// as "789" or "2+2=". `None` unless every word after the verb is a whole number, a sign or a
    /// separator, and a digit is among them.
    pub fn request(words: &str) -> Option<String> {
        let core = SpokenNumbers::core(words);
        if core.len() < 2 || !["press", "enter", "hit", "tap", "type"].contains(&core[0].as_str()) {
            return None;
        }
        Self::keys(&core[1..])
    }

    /// The keys typed text names, as "7 8 9" or "2+2=".
    pub fn typed(text: &str) -> Option<String> {
        let spaced = re!(r"([x×*/÷+=−-])").replace_all(text, " $1 ");
        Self::keys(&SpokenNumbers::core(&spaced))
    }

    fn keys(given: &[String]) -> Option<String> {
        let words = match given.first() {
            Some(first) if first == "the" => &given[1..],
            _ => given,
        };
        let mut keys = String::new();
        let mut part: Vec<String> = vec![];
        let digits = |part: &mut Vec<String>, keys: &mut String| -> bool {
            if part.is_empty() {
                return true;
            }
            let Some(numbers) = SpokenNumbers::numbers(part) else {
                return false;
            };
            for number in numbers {
                if number.is_negative() || !number.at_most(whole(999_999_999)) || !number.is_whole()
                {
                    return false;
                }
                keys.push_str(&number.text());
            }
            part.clear();
            true
        };
        let mut index = 0;
        while index < words.len() {
            if let Some((phrase, sign)) = SIGNS.iter().find(|(p, _)| at(words, index, p)) {
                if !digits(&mut part, &mut keys) {
                    return None;
                }
                keys.push(*sign);
                index += phrase.len();
            } else {
                part.push(words[index].clone());
                index += 1;
            }
        }
        // Keys start with a digit, so a sign alone or words such as "x = 1" press nothing.
        if !digits(&mut part, &mut keys)
            || keys.chars().count() > 32
            || !keys.starts_with(|c: char| c.is_ascii_digit())
        {
            return None;
        }
        Some(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_in_spoken_and_written_words() {
        for (words, answer) in [
            ("What is 84 times 36?", "84 times 36 is 3024"),
            ("Um, what is 84 times 36?", "84 times 36 is 3024"),
            (
                "What is eighty four times thirty six?",
                "84 times 36 is 3024",
            ),
            ("84 times 36", "84 times 36 is 3024"),
            ("84 x 36", "84 times 36 is 3024"),
            ("84x36", "84 times 36 is 3024"),
            ("what's 12 plus 30", "12 plus 30 is 42"),
            ("two plus two", "2 plus 2 is 4"),
            ("10 divided by 4", "10 divided by 4 is 2.5"),
            ("15 percent of 80", "15 percent of 80 is 12"),
            ("What is 15% of 80?", "15 percent of 80 is 12"),
            ("what is 2 plus 3 times 4", "2 plus 3 times 4 is 14"),
            (
                "what is one hundred and five minus five",
                "105 minus 5 is 100",
            ),
            ("what is twenty-three times 2", "23 times 2 is 46"),
            ("10 divided by 3", "10 divided by 3 is about 3.3333"),
            ("8 divided by 0", "Dividing by zero has no answer."),
        ] {
            assert_eq!(SpokenSum::answer(words).as_deref(), Some(answer), "{words}");
        }
    }

    #[test]
    fn words_that_are_not_only_a_sum_are_no_sum() {
        for words in [
            "What is the capital of Australia?",
            "84",
            "what is 84",
            "times 36",
            "what is x times 2",
            "add 2 and 2",
            "two plus",
            "what is 2 plus 2 apples",
            "open calculator and add 2 and 2",
            "what time is it",
            "what is four eight times 2",
            "percent of 80",
        ] {
            assert_eq!(SpokenSum::answer(words), None, "{words}");
        }
    }

    #[test]
    fn a_sum_is_an_answer_and_typed_sums_stay_calculations() {
        let sum = DesktopCommand::direct("What is 84 times 36?").unwrap();
        assert_eq!(sum.action, DesktopCommandKind::Answer);
        assert_eq!(sum.text.as_deref(), Some("84 times 36 is 3024"));
        assert_eq!(
            DesktopCommand::direct("Calculate 84*36").unwrap().action,
            DesktopCommandKind::Calculate
        );
        assert_eq!(
            DesktopCommand::direct("84*36").unwrap().text.as_deref(),
            Some("84*36")
        );
        assert_eq!(
            DesktopCommand::direct("What is the capital of Australia?"),
            None
        );
    }

    #[test]
    fn sums_said_as_commands() {
        for (words, answer, expression) in [
            ("add 2 and 2", "2 plus 2 is 4", Some("2+2")),
            ("Add 2 and 2.", "2 plus 2 is 4", Some("2+2")),
            ("add two and two", "2 plus 2 is 4", Some("2+2")),
            ("add 2 to 2", "2 plus 2 is 4", Some("2+2")),
            ("add 2 plus 2", "2 plus 2 is 4", Some("2+2")),
            (
                "add 12, 7 and 30",
                "12 plus 7 plus 30 is 49",
                Some("12+7+30"),
            ),
            ("subtract 3 from 10", "10 minus 3 is 7", Some("10-3")),
            ("multiply 6 by 7", "6 times 7 is 42", Some("6*7")),
            ("multiply 6 and 7", "6 times 7 is 42", Some("6*7")),
            ("divide 10 by 2", "10 divided by 2 is 5", Some("10/2")),
            ("Please add two and two.", "2 plus 2 is 4", Some("2+2")),
            ("can you add 2 and 2 for me", "2 plus 2 is 4", Some("2+2")),
            // Calculator takes whole numbers only, and nothing divides by zero.
            ("add 2.5 and 1", "2.5 plus 1 is 3.5", None),
            ("divide 10 by 0", "Dividing by zero has no answer.", None),
        ] {
            let sum = SpokenSum::command(words).unwrap_or_else(|| panic!("{words}"));
            assert_eq!(sum.answer, answer, "{words}");
            assert_eq!(sum.expression.as_deref(), expression, "{words}");
            let direct = DesktopCommand::direct(words).unwrap();
            assert_eq!(direct.action, DesktopCommandKind::Answer, "{words}");
            assert_eq!(direct.text.as_deref(), Some(answer), "{words}");
        }
    }

    #[test]
    fn other_requests_that_begin_like_a_sum_are_no_sum() {
        for words in [
            "add milk and eggs to my list",
            "add speech under voice control",
            "add 2 and 2 to the chart",
            "multiply the image",
            "add 2",
            "subtract 3",
            "divide 10",
            "add a column",
            "add 2 to the list",
            "open calculator and add 2 and 2",
            "add 2 and 2 apples",
        ] {
            assert_eq!(SpokenSum::command(words), None, "{words}");
            assert_eq!(DesktopCommand::direct(words), None, "{words}");
        }
    }

    #[test]
    fn numbers_as_spoken_draw_that_chart() {
        for words in [
            "Make a bar chart of 4, 8, 15, 16 and 23",
            "make a bar chart of 4 8 15 16 and 23",
            "Can you make a bar chart of 4, 8, 15, 16 and 23?",
            "Make a bar chart of four, eight, fifteen, sixteen and twenty-three.",
        ] {
            let command = DesktopCommand::direct(words).unwrap_or_else(|| panic!("{words}"));
            assert_eq!(command.action, DesktopCommandKind::Bar, "{words}");
            assert_eq!(
                command.labels.unwrap(),
                ["1", "2", "3", "4", "5"],
                "{words}"
            );
            assert_eq!(
                command.values.unwrap(),
                [4.0, 8.0, 15.0, 16.0, 23.0],
                "{words}"
            );
            assert_eq!(command.title.as_deref(), Some("4, 8, 15, 16 and 23"));
        }
        let labeled = DesktopCommand::direct("make a bar chart of monday 40 tuesday 90").unwrap();
        assert_eq!(labeled.labels.unwrap(), ["Monday", "Tuesday"]);
        assert_eq!(labeled.values.unwrap(), [40.0, 90.0]);
        assert_eq!(
            DesktopCommand::direct("Draw a pie chart of 30 and 70")
                .unwrap()
                .action,
            DesktopCommandKind::Pie
        );
        assert_eq!(
            DesktopCommand::direct("make a doughnut chart of north 12, south 18 and east 5")
                .unwrap()
                .action,
            DesktopCommandKind::Donut
        );
    }

    #[test]
    fn words_that_are_not_two_to_eight_numbers_stay_as_they_were() {
        for words in [
            "make a bar chart of the selected table",
            "make a bar chart of 4",
            "make a chart of sales",
            "make a bar chart of 1 2 3 4 5 6 7 8 9",
            "make a bar chart of monday 40 90",
            "make a bar chart of 0 and 0",
            "make a line chart of 4 and 8",
            "make a bar chart of 4 and 8 and email it",
        ] {
            assert_eq!(DesktopCommand::direct(words), None, "{words}");
        }
        assert_eq!(
            DesktopCommand::direct("Make it a pie chart")
                .unwrap()
                .action,
            DesktopCommandKind::Pie
        );
        assert_eq!(
            DesktopCommand::direct("Make it a donut chart with updated numbers"),
            None
        );
    }

    #[test]
    fn keys_as_spoken() {
        for (words, wanted) in [
            ("press 7, 8, 9", "789"),
            ("Press 7, 8, 9.", "789"),
            ("press seven eight nine", "789"),
            ("press 7 8 and 9", "789"),
            ("press 8", "8"),
            ("Press eight.", "8"),
            ("press 12", "12"),
            ("enter 2 plus 2 equals", "2+2="),
            ("hit 1 0 0", "100"),
            ("press 7 8 9 please", "789"),
        ] {
            assert_eq!(
                CalculatorKeys::request(words).as_deref(),
                Some(wanted),
                "{words}"
            );
        }
        assert_eq!(CalculatorKeys::typed("7 8 9").as_deref(), Some("789"));
        assert_eq!(CalculatorKeys::typed("2+2=").as_deref(), Some("2+2="));
    }

    #[test]
    fn other_keys_and_words_are_no_calculator_keys() {
        for words in [
            "press enter",
            "press return",
            "press tab",
            "press 1 for yes",
            "press plus",
            "press New Game",
            "press",
            "press command w",
            "press 2.5",
        ] {
            assert_eq!(CalculatorKeys::request(words), None, "{words}");
        }
        for text in ["x = 1", "hello", "see you at noon"] {
            assert_eq!(CalculatorKeys::typed(text), None, "{text}");
        }
        assert!(is_calculator(Some("org.gnome.Calculator")));
        assert!(!is_calculator(Some("org.gnome.TextEditor")));
    }
}
