use std::ops::Range;

use regex::{Regex, RegexBuilder};
use zeroize::Zeroizing;

use crate::{Line, Match, Rect};

const NEAR_MIN: usize = 5;

pub enum Query {
    Words(Zeroizing<Vec<char>>),
    Pattern(Regex),
}

pub struct Hit {
    pub found: Match,
    line: usize,
    first: usize,
    last: usize,
}

fn fold(c: char) -> Option<char> {
    match c {
        '\u{064B}'..='\u{0655}' | '\u{0670}' | '\u{0640}' | '\u{200E}' | '\u{200F}' => None,
        'أ' | 'إ' | 'آ' | 'ٱ' => Some('ا'),
        c => Some(c),
    }
}

fn push_folded(text: impl Iterator<Item = char>, out: &mut Vec<char>) {
    for c in text.filter_map(fold) {
        if !c.is_whitespace() {
            out.push(c);
        } else if out.last().is_some_and(|l| *l != ' ') {
            out.push(' ');
        }
    }
}

fn push_normalized(text: &str, out: &mut Vec<char>) {
    push_folded(text.chars().flat_map(char::to_lowercase), out);
}

impl Query {
    pub fn words(text: &str) -> Self {
        Self::Words(Zeroizing::new(normalize(text).chars().collect()))
    }

    pub fn pattern(text: &str) -> Option<Self> {
        if text.trim().is_empty() {
            return Some(Self::words(""));
        }
        let folded: Zeroizing<String> = Zeroizing::new(text.chars().filter_map(fold).collect());
        let built = RegexBuilder::new(&folded).case_insensitive(true).size_limit(1 << 21).build();
        built.ok().map(Self::Pattern)
    }
}

pub fn normalize(text: &str) -> String {
    let mut out = Vec::new();
    push_normalized(text, &mut out);
    if out.last() == Some(&' ') {
        out.pop();
    }
    out.into_iter().collect()
}

fn within_one_edit(a: &[char], b: &[char]) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if long.len() - short.len() > 1 {
        return false;
    }
    let same = short.iter().zip(long).take_while(|(x, y)| x == y).count();
    if short.len() == long.len() {
        same == short.len() || short[same + 1..] == long[same + 1..]
    } else {
        short[same..] == long[same + 1..]
    }
}

struct Letters {
    chars: Zeroizing<Vec<char>>,
    owner: Vec<usize>,
}

impl Letters {
    fn of(line: &Line, lower: bool) -> Self {
        let mut chars = Zeroizing::new(Vec::with_capacity(line.glyphs.len() * 4));
        let mut owner = Vec::with_capacity(line.glyphs.len() * 2);
        for (i, glyph) in line.glyphs.iter().enumerate() {
            if glyph.space_before && chars.last().is_some_and(|c| *c != ' ') {
                chars.push(' ');
            }
            if lower {
                push_normalized(&glyph.text, &mut chars);
            } else {
                push_folded(glyph.text.chars(), &mut chars);
            }
            owner.resize(chars.len(), i);
        }
        Self { chars, owner }
    }

    fn hit(&self, lines: &[Line], line: usize, span: Range<usize>, near: bool) -> Option<Hit> {
        let mut inked = span.filter(|i| self.chars[*i] != ' ').map(|i| self.owner[i]);
        let first = inked.next()?;
        let last = inked.next_back().unwrap_or(first);
        let Line { glyphs, rect: whole } = &lines[line];
        let rect = glyphs[first..=last].iter().fold(Rect::default(), |r, g| r.union(&g.rect));
        let tall = Rect::new(rect.x, whole.y, rect.w, whole.h).union(&rect);
        let rect = if tall.h <= 2 * rect.h { tall } else { rect };
        Some(Hit { found: Match { rect, near }, line, first, last })
    }
}

fn search_words(lines: &[Line], line: usize, query: &[char], out: &mut Vec<Hit>) {
    let letters = Letters::of(&lines[line], true);
    let chars = &letters.chars;
    let n = query.len();
    let mut taken = vec![false; chars.len()];
    let mut add = |start: usize, len: usize, near: bool, taken: &mut [bool]| {
        taken[start..start + len].fill(true);
        out.extend(letters.hit(lines, line, start..start + len, near));
    };

    let mut i = 0;
    while i + n <= chars.len() {
        if chars[i..i + n] == *query {
            add(i, n, false, &mut taken);
            i += n;
        } else {
            i += 1;
        }
    }
    if n < NEAR_MIN {
        return;
    }
    for i in 0..chars.len() {
        for len in [n, n + 1, n - 1] {
            let Some(window) = chars.get(i..i + len) else {
                continue;
            };
            if window[0] == ' '
                || window[len - 1] == ' '
                || !within_one_edit(window, query)
                || taken[i..i + len].contains(&true)
            {
                continue;
            }
            add(i, len, true, &mut taken);
            break;
        }
    }
}

fn search_pattern(lines: &[Line], line: usize, pattern: &Regex, out: &mut Vec<Hit>) {
    let letters = Letters::of(&lines[line], false);
    let text: Zeroizing<String> = Zeroizing::new(letters.chars.iter().collect());
    let (mut byte, mut at) = (0, 0);
    for m in pattern.find_iter(&text) {
        let start = at + text[byte..m.start()].chars().count();
        at = start + m.as_str().chars().count();
        byte = m.end();
        out.extend(letters.hit(lines, line, start..at, false));
    }
}

pub fn search(lines: &[Line], query: &Query) -> Vec<Hit> {
    let mut out = Vec::new();
    for i in 0..lines.len() {
        match query {
            Query::Words(words) if words.is_empty() => {}
            Query::Words(words) => search_words(lines, i, words, &mut out),
            Query::Pattern(pattern) => search_pattern(lines, i, pattern, &mut out),
        }
    }
    drop_overlapping(out)
}

pub fn find(lines: &[Line], query: &str) -> Vec<Match> {
    search(lines, &Query::words(query)).iter().map(|h| h.found).collect()
}

pub fn copy(lines: &[Line], hit: &Hit, whole_line: bool) -> Zeroizing<String> {
    let glyphs = &lines[hit.line].glyphs;
    let part = if whole_line { &glyphs[..] } else { &glyphs[hit.first..=hit.last] };
    let size = part.iter().map(|g| g.text.len() + 1).sum();
    let mut text = Zeroizing::new(String::with_capacity(size));
    for (i, glyph) in part.iter().enumerate() {
        if i > 0 && glyph.space_before {
            text.push(' ');
        }
        text.push_str(&glyph.text);
    }
    text
}

fn drop_overlapping(mut hits: Vec<Hit>) -> Vec<Hit> {
    hits.sort_by_key(|h| (h.found.near, h.found.rect.h));
    let mut kept: Vec<Hit> = Vec::with_capacity(hits.len());
    for hit in hits {
        let rect = hit.found.rect;
        let same = |k: &Hit| {
            let other = k.found.rect;
            2 * other.intersect(&rect).area() > other.area().min(rect.area())
        };
        if !kept.iter().any(same) {
            kept.push(hit);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Glyph, Rect};

    fn line(text: &str) -> Line {
        let mut glyphs = Vec::new();
        let mut space = false;
        for (i, c) in text.chars().enumerate() {
            if c == ' ' {
                space = true;
                continue;
            }
            glyphs.push(Glyph {
                text: c.to_string(),
                rect: Rect::new(i as i32 * 10, 0, 10, 20),
                space_before: space,
            });
            space = false;
        }
        Line {
            rect: Rect::new(0, 0, text.chars().count() as i32 * 10, 20),
            glyphs,
        }
    }

    fn hit(text: &str, query: &str) -> Vec<Match> {
        find(&[line(text)], query)
    }

    fn exact(x: i32, w: i32) -> Match {
        Match { rect: Rect::new(x, 0, w, 20), near: false }
    }

    #[test]
    fn ignores_case() {
        assert_eq!(hit("Commit", "commit"), vec![exact(0, 60)]);
    }

    #[test]
    fn matches_part_of_word() {
        assert_eq!(hit("commit", "mit"), vec![exact(30, 30)]);
    }

    #[test]
    fn matches_phrase_across_words() {
        assert_eq!(hit("a git commit", "git  commit"), vec![exact(20, 100)]);
    }

    #[test]
    fn repeated_matches() {
        assert_eq!(hit("go go", "go").len(), 2);
    }

    #[test]
    fn arabic_forms() {
        assert_eq!(hit("أَحْمَد", "احمد").len(), 1);
        assert_eq!(hit("احمد", "أحمد").len(), 1);
        assert_eq!(hit("مـــرحبا", "مرحبا").len(), 1);
        assert_eq!(hit("ا\u{0654}حمد", "أحمد").len(), 1);
        assert_eq!(hit("كتاب ـ قمر", "كتاب قمر").len(), 1);
    }

    #[test]
    fn near_match() {
        for text in ["commlt", "comit", "commiit"] {
            let m = hit(text, "commit");
            assert_eq!(m.len(), 1, "{text}");
            assert!(m[0].near, "{text}");
        }
        assert!(hit("cut", "cat").is_empty());
        assert!(hit("comnnlt", "commit").is_empty());
    }

    #[test]
    fn exact_beats_near() {
        let m = hit("commit commlt", "commit");
        assert_eq!(m.len(), 2);
        assert_eq!(m.iter().filter(|m| m.near).count(), 1);
        assert_eq!(hit("commits", "commit"), vec![exact(0, 60)]);
    }

    #[test]
    fn same_place_counts_once() {
        let mut shifted = line("commlt");
        for g in &mut shifted.glyphs {
            g.rect.y += 2;
        }
        assert_eq!(find(&[shifted, line("commit")], "commit"), vec![exact(0, 60)]);
    }

    #[test]
    fn tighter_box_wins() {
        let mut loose = line("commit");
        for g in &mut loose.glyphs {
            g.rect = Rect::new(g.rect.x, -12, g.rect.w, 28);
        }
        assert_eq!(find(&[loose, line("commit")], "commit"), vec![exact(0, 60)]);
    }

    #[test]
    fn marks_share_the_height_of_their_line() {
        let mut l = line("on it");
        for g in &mut l.glyphs[..2] {
            g.rect = Rect::new(g.rect.x, 6, 10, 12);
        }
        assert_eq!(find(&[l.clone()], "on"), vec![exact(0, 20)]);
        l.rect = Rect::new(0, -40, 50, 60);
        assert_eq!(find(&[l], "on")[0].rect.h, 12);
    }

    fn matched(text: &str, pattern: &str) -> Vec<String> {
        let lines = [line(text)];
        let hits = search(&lines, &Query::pattern(pattern).expect(pattern));
        hits.iter().map(|h| copy(&lines, h, false).to_string()).collect()
    }

    #[test]
    fn patterns_match_what_they_describe() {
        let text = "See https://ayn.dev/a?b=1 or 10.0.0.7 and ERROR 42";
        assert_eq!(matched(text, r"https?://\S+"), ["https://ayn.dev/a?b=1"]);
        assert_eq!(matched(text, r"\d+\.\d+\.\d+\.\d+"), ["10.0.0.7"]);
        assert_eq!(matched(text, "error|failed"), ["ERROR"]);
        assert_eq!(matched(text, r"error \d+"), ["ERROR 42"]);
        assert_eq!(matched(text, "(?-i)error"), Vec::<String>::new());
        assert_eq!(matched(text, r"^see\b"), ["See"]);
        assert_eq!(matched(text, r"\d+$"), ["42"]);
    }

    #[test]
    fn patterns_mark_the_right_letters() {
        let lines = [line("é a git commit")];
        let hits = search(&lines, &Query::pattern(r"g\w+ c").unwrap());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].found, exact(40, 50));
    }

    #[test]
    fn patterns_fold_arabic_forms() {
        assert_eq!(matched("أَحْمَد هنا", "احم."), ["أَحْمَد"]);
        assert_eq!(matched("احمد هنا", "أحم."), ["احمد"]);
    }

    #[test]
    fn empty_and_unfinished_patterns_mark_nothing() {
        for pattern in ["x*", "zz|", " ", "", "^"] {
            assert_eq!(matched("a b c", pattern), Vec::<String>::new(), "{pattern}");
        }
        for pattern in ["(a", "[a", "a{2", r"a\", "*", r"(\w{1000}){1000}"] {
            let valid = Query::pattern(pattern).is_some();
            assert!(!valid || pattern == "a{2", "{pattern}");
        }
    }

    #[test]
    fn hard_patterns_are_fast() {
        let lines: Vec<Line> = (0..500).map(|_| line(&"a".repeat(80))).collect();
        let t = std::time::Instant::now();
        search(&lines, &Query::pattern("(a+)+b").unwrap());
        assert!(t.elapsed().as_millis() < 100, "{:?}", t.elapsed());
    }

    #[test]
    fn copies_the_match_or_its_line_as_written() {
        let lines = [line("The Quick  brown fox")];
        for (query, part) in [("quick br", "Quick br"), ("quack", "Quick"), ("slow", "")] {
            let hits = search(&lines, &Query::words(query));
            let copied = hits.first().map(|h| copy(&lines, h, false).to_string());
            assert_eq!(copied.unwrap_or_default(), part, "{query}");
        }
        let hits = search(&lines, &Query::words("fox"));
        assert_eq!(*copy(&lines, &hits[0], true), "The Quick brown fox");
    }

    #[test]
    fn blank_query() {
        assert!(hit("a b c", "").is_empty());
        assert!(hit("a b c", "   ").is_empty());
        assert!(hit("a b c", "ـ").is_empty());
    }

    #[test]
    fn large_input_is_fast() {
        let lines: Vec<Line> = (0..500)
            .map(|row| {
                let mut l = line("some words that fill up a line of text with commlt");
                for g in &mut l.glyphs {
                    g.rect.y = row * 20;
                }
                l.rect.y = row * 20;
                l
            })
            .collect();
        let t = std::time::Instant::now();
        assert_eq!(find(&lines, "commit").len(), 500);
        assert!(t.elapsed().as_millis() < 16, "{:?}", t.elapsed());
    }
}
