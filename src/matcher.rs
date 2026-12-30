use zeroize::Zeroizing;

use crate::{Line, Match, Rect};

const NEAR_MIN: usize = 5;

fn push_normalized(text: &str, out: &mut Vec<char>) {
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            '\u{064B}'..='\u{0655}' | '\u{0670}' | '\u{0640}' | '\u{200E}' | '\u{200F}' => {}
            'أ' | 'إ' | 'آ' | 'ٱ' => out.push('ا'),
            c if c.is_whitespace() => {
                if out.last().is_some_and(|l| *l != ' ') {
                    out.push(' ');
                }
            }
            c => out.push(c),
        }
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

fn search_line(line: &Line, query: &[char], out: &mut Vec<Match>) {
    let mut chars = Zeroizing::new(Vec::with_capacity(line.glyphs.len() * 4));
    let mut owner = Vec::with_capacity(line.glyphs.len() * 2);
    for (i, glyph) in line.glyphs.iter().enumerate() {
        if glyph.space_before && chars.last().is_some_and(|c| *c != ' ') {
            chars.push(' ');
        }
        push_normalized(&glyph.text, &mut chars);
        owner.resize(chars.len(), i);
    }

    let n = query.len();
    let mut taken = vec![false; chars.len()];
    let mut add = |start: usize, len: usize, near: bool, taken: &mut [bool]| {
        let rect = (start..start + len)
            .filter(|i| chars[*i] != ' ')
            .fold(Rect::default(), |r, i| r.union(&line.glyphs[owner[i]].rect));
        taken[start..start + len].fill(true);
        let tall = Rect::new(rect.x, line.rect.y, rect.w, line.rect.h).union(&rect);
        let rect = if tall.h <= 2 * rect.h { tall } else { rect };
        out.push(Match { rect, near });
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

pub fn find(lines: &[Line], query: &str) -> Vec<Match> {
    let query: Zeroizing<Vec<char>> = Zeroizing::new(normalize(query).chars().collect());
    let mut out = Vec::new();
    if !query.is_empty() {
        for line in lines {
            search_line(line, &query, &mut out);
        }
    }
    drop_overlapping(out)
}

fn drop_overlapping(mut found: Vec<Match>) -> Vec<Match> {
    found.sort_by_key(|m| (m.near, m.rect.h));
    let mut kept: Vec<Match> = Vec::with_capacity(found.len());
    for m in found {
        let same = |k: &Match| {
            2 * k.rect.intersect(&m.rect).area() > k.rect.area().min(m.rect.area())
        };
        if !kept.iter().any(same) {
            kept.push(m);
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
