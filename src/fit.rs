use crate::{Frame, Line, Rect};

const FAINT: f32 = 12.0;
const INK: f32 = 0.25;

struct Band {
    x: i32,
    columns: Vec<bool>,
    rows: Vec<bool>,
}

fn luma(px: &[u8]) -> f32 {
    px[0] as f32 * 0.114 + px[1] as f32 * 0.587 + px[2] as f32 * 0.299
}

fn band(frame: &Frame, area: Rect) -> Option<Band> {
    let area = area.intersect(&frame.bounds());
    if area.is_empty() {
        return None;
    }
    let mut counts = [0i32; 256];
    let row = |y: i32| {
        let from = (y as usize * frame.width as usize + area.x as usize) * 4;
        frame.bgrx[from..from + area.w as usize * 4].as_chunks::<4>().0.iter().map(|p| luma(p))
    };
    for v in (area.y..area.bottom()).flat_map(row) {
        counts[v as usize] += 1;
    }
    let mut left = area.w * area.h / 2;
    let back = counts.iter().position(|n| {
        left -= n;
        left < 0
    })? as f32;
    let values = || counts.iter().enumerate().filter(|(_, n)| **n > 0).map(|(v, _)| v as f32);
    let far = values().map(|v| (v - back).abs()).fold(0.0, f32::max);
    let least = (far * INK).max(FAINT);
    let mut columns = vec![false; area.w as usize];
    let mut rows = vec![false; area.h as usize];
    for (y, inked) in (area.y..area.bottom()).zip(&mut rows) {
        for (v, column) in row(y).zip(&mut columns) {
            let ink = (v - back).abs() > least;
            *column |= ink;
            *inked |= ink;
        }
    }
    Some(Band { x: area.x, columns, rows })
}

fn widest_gap(columns: &[bool], from: i32, to: i32, expected: i32) -> Option<(i32, i32)> {
    let mut gaps = Vec::new();
    let mut start = from;
    for x in from..=to {
        if x == to || columns.get(x as usize).copied().unwrap_or(true) {
            if x - start > 1 {
                gaps.push((start, x));
            }
            start = x + 1;
        }
    }
    gaps.into_iter().max_by_key(|(a, b)| (b - a, -((a + b) / 2 - expected).abs()))
}

fn outer_edge(inked: impl Fn(i32) -> Option<bool>, edge: i32, step: i32, h: i32) -> Option<i32> {
    let space = (h / 5).max(3);
    let (mut last, mut blank, mut at) = (None, 0, edge);
    while blank < space {
        if (at - edge).abs() > h {
            return None;
        }
        match inked(at) {
            Some(true) => (last, blank) = (Some(at), 0),
            Some(false) => blank += 1,
            None => break,
        }
        at += step;
    }
    last.or_else(|| (0..h / 2).map(|i| edge - i * step).find(|x| inked(*x) == Some(true)))
}

pub fn fit(frame: &Frame, line: &mut Line) {
    let mut heights: Vec<i32> = line.glyphs.iter().map(|g| g.rect.h).collect();
    heights.sort_unstable();
    let Some(h) = heights.get(heights.len() / 2).copied() else {
        return;
    };
    let usual = line.glyphs.iter().filter(|g| 2 * g.rect.h <= 3 * h);
    let rows = usual.fold(Rect::default(), |r, g| r.union(&g.rect));
    line.rect = Rect::new(line.rect.x, rows.y, line.rect.w, rows.h);
    let area = Rect::new(line.rect.x - h, line.rect.y, line.rect.w + 2 * h, line.rect.h);
    let Some(band) = band(frame, area) else {
        return;
    };
    let mut words: Vec<_> =
        line.glyphs.chunk_by_mut(|_, next| !next.space_before).map(|w| (w, 0, 0)).collect();
    for (word, left, right) in &mut words {
        *left = word.iter().map(|g| g.rect.x).min().unwrap_or(0);
        *right = word.iter().map(|g| g.rect.right()).max().unwrap_or(0);
    }
    words.sort_by_key(|w| w.1);
    let old: Vec<(i32, i32)> = words.iter().map(|w| (w.1, w.2)).collect();
    let inked = |x: i32| band.columns.get(usize::try_from(x - band.x).ok()?).copied();
    for i in 0..=words.len() {
        let beside = i > 0 && i < words.len() && old[i].0 - old[i - 1].1 <= h;
        if beside {
            let last = words[i - 1].0.iter().max_by_key(|g| g.rect.right()).map(|g| g.rect.x);
            let first = words[i].0.iter().min_by_key(|g| g.rect.x).map(|g| g.rect.right());
            let (Some(from), Some(to)) = (last, first) else { continue };
            let from = from.max(words[i - 1].1 + 1) - band.x;
            let expected = (old[i - 1].1 + old[i].0) / 2 - band.x;
            if let Some((start, end)) = widest_gap(&band.columns, from, to - band.x, expected) {
                words[i - 1].2 = start + band.x;
                words[i].1 = end + band.x;
            }
            continue;
        }
        if i > 0
            && let Some(x) = outer_edge(inked, old[i - 1].1 - 1, 1, h)
        {
            words[i - 1].2 = x + 1;
        }
        if i < words.len()
            && let Some(x) = outer_edge(inked, old[i].0, -1, h)
        {
            words[i].1 = x;
        }
    }
    for ((word, left, right), (from, to)) in words.into_iter().zip(old) {
        if right <= left || to <= from {
            continue;
        }
        let slight = (left - from).abs().max((right - to).abs()) < h;
        let at = |x: i32| match slight {
            true => left + ((x - from) * (right - left) + (to - from) / 2) / (to - from),
            false => x.clamp(left, right),
        };
        for g in word {
            let (x, end) = (at(g.rect.x), at(g.rect.right()));
            g.rect.x = x;
            g.rect.w = (end - x).max(1);
        }
    }
    let glyphs = line.glyphs.iter().fold(Rect::default(), |r, g| r.union(&g.rect));
    line.rect.x = glyphs.x;
    line.rect.w = glyphs.w;
    let top = band.rows.iter().position(|r| *r);
    let end = band.rows.iter().rposition(|r| *r);
    if let (Some(top), Some(end)) = (top, end) {
        line.rect.y = line.rect.y.max(0) + top as i32;
        line.rect.h = (end - top + 1) as i32;
        for g in &mut line.glyphs {
            let y = g.rect.y.clamp(line.rect.y, line.rect.bottom() - 1);
            let bottom = g.rect.bottom().clamp(y + 1, line.rect.bottom());
            (g.rect.y, g.rect.h) = (y, bottom - y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Glyph;

    fn shown(blocks: &[(i32, i32)]) -> Frame {
        let mut frame = Frame::filled(300, 40, [250; 3]);
        for (x, end) in blocks {
            frame.fill(&Rect::new(*x, 10, end - x, 12), [20; 3]);
        }
        frame
    }

    fn line(words: &[(i32, i32)]) -> Line {
        let glyphs: Vec<Glyph> = words
            .iter()
            .enumerate()
            .map(|(i, (x, end))| Glyph {
                text: "a".into(),
                rect: Rect::new(*x, 4, end - x, 24),
                space_before: i > 0,
            })
            .collect();
        let rect = glyphs.iter().fold(Rect::default(), |r, g| r.union(&g.rect));
        Line { glyphs, rect }
    }

    fn edges(line: &Line) -> Vec<(i32, i32)> {
        line.glyphs.iter().map(|g| (g.rect.x, g.rect.right())).collect()
    }

    #[test]
    fn edges_move_to_the_ink() {
        let mut l = line(&[(20, 54), (68, 97)]);
        fit(&shown(&[(20, 60), (66, 100)]), &mut l);
        assert_eq!(edges(&l), [(20, 60), (66, 100)]);
        assert_eq!((l.rect.y, l.rect.h), (10, 12));
    }

    #[test]
    fn a_letter_box_over_two_lines_does_not_pull_in_the_line_above() {
        let mut frame = shown(&[(20, 50), (70, 90), (110, 130)]);
        frame.fill(&Rect::new(20, 0, 120, 6), [20; 3]);
        let mut l = line(&[(20, 50), (64, 90), (110, 130)]);
        for g in &mut l.glyphs[..2] {
            g.rect = Rect::new(g.rect.x, 9, g.rect.w, 14);
        }
        l.glyphs[2].rect = Rect::new(110, 0, 20, 30);
        l.rect = Rect::new(20, 0, 120, 30);
        fit(&frame, &mut l);
        assert_eq!(edges(&l), [(20, 50), (70, 90), (110, 130)]);
        assert_eq!((l.rect.y, l.rect.h), (10, 12));
    }

    #[test]
    fn a_far_too_wide_last_letter_does_not_squeeze_the_others() {
        let mut l = line(&[(20, 40), (40, 60), (60, 150), (112, 150)]);
        l.glyphs[1].space_before = false;
        l.glyphs[2].space_before = false;
        fit(&shown(&[(20, 38), (41, 58), (61, 66), (112, 150)]), &mut l);
        assert_eq!(edges(&l)[..3], [(20, 40), (40, 60), (60, 66)]);
    }

    #[test]
    fn a_skipped_word_is_not_swallowed() {
        let mut l = line(&[(20, 58), (160, 198)]);
        fit(&shown(&[(20, 60), (66, 100), (106, 152), (158, 200)]), &mut l);
        assert_eq!(edges(&l), [(20, 60), (158, 200)]);
    }

    #[test]
    fn unclear_pixels_change_nothing() {
        let mut frame = Frame::filled(300, 40, [0; 3]);
        for x in 0..300 {
            frame.fill(&Rect::new(x, 0, 1, 40), [(x * 97 % 251) as u8; 3]);
        }
        let mut l = line(&[(120, 158), (164, 198)]);
        fit(&frame, &mut l);
        for ((a, b), (x, y)) in edges(&l).into_iter().zip([(120, 158), (164, 198)]) {
            assert!((a - x).abs() <= 6 && (b - y).abs() <= 6, "{a} {b}");
        }
    }
}
