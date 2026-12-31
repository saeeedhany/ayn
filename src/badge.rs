use zeroize::Zeroizing;

const STEP: u8 = 6;
const HEIGHT: std::ops::RangeInclusive<usize> = 10..=48;
const MIN_WIDTH: usize = 16;

pub struct Row {
    pub y: usize,
    pub from: usize,
    pub to: usize,
    pub inside: usize,
    longest: usize,
}

pub struct Badge {
    pub rows: Vec<Row>,
    pub from: usize,
    pub to: usize,
    filled: usize,
}

impl Badge {
    fn add(&mut self, y: usize, from: usize, to: usize) {
        let long = to - from;
        self.from = self.from.min(from);
        self.to = self.to.max(to);
        self.filled += long;
        if self.rows.last().is_none_or(|r| r.y != y) {
            self.rows.push(Row { y, from, to, inside: from + long / 2, longest: long });
            return;
        }
        let Some(row) = self.rows.last_mut() else { return };
        row.from = row.from.min(from);
        row.to = row.to.max(to);
        if long > row.longest {
            (row.longest, row.inside) = (long, from + long / 2);
        }
    }

    fn is_box(&self) -> bool {
        let (w, h) = (self.to - self.from, self.rows.len());
        let whole: usize = self.rows.iter().map(|r| r.to - r.from).sum();
        let edge = |rows: &[Row]| rows.iter().any(|r| 2 * r.longest >= w);
        HEIGHT.contains(&h)
            && w >= MIN_WIDTH
            && 5 * w >= 7 * h
            && 5 * self.filled >= 2 * whole
            && edge(&self.rows[..3])
            && edge(&self.rows[h - 3..])
    }
}

fn root(parents: &mut [u32], mut i: u32) -> u32 {
    while parents[i as usize] != i {
        parents[i as usize] = parents[parents[i as usize] as usize];
        i = parents[i as usize];
    }
    i
}

pub fn badges<'a>(width: usize, height: usize, row: impl Fn(usize) -> &'a [[u8; 4]]) -> Vec<Badge> {
    let alike = |a: &[u8; 4], b: &[u8; 4]| (0..3).all(|c| a[c].abs_diff(b[c]) <= STEP);
    let mut runs: Zeroizing<Vec<[u32; 3]>> = Zeroizing::new(Vec::new());
    let mut parents: Vec<u32> = Vec::new();
    let mut above = 0..0;
    for y in 0..height {
        let pixels = row(y);
        let first = runs.len();
        let mut from = 0;
        for x in 1..=width {
            if x == width || !alike(&pixels[x - 1], &pixels[x]) {
                parents.push(runs.len() as u32);
                runs.push([y as u32, from as u32, x as u32]);
                from = x;
            }
        }
        let mut up = above.start;
        for i in first..runs.len() {
            let [_, from, to] = runs[i];
            while up < above.end && runs[up][2] <= from {
                up += 1;
            }
            let mut over = up;
            while over < above.end && runs[over][1] < to {
                let x = from.max(runs[over][1]) as usize;
                if alike(&pixels[x], &row(y - 1)[x]) {
                    let (a, b) = (root(&mut parents, over as u32), root(&mut parents, i as u32));
                    parents[a.max(b) as usize] = a.min(b);
                }
                over += 1;
            }
        }
        above = first..runs.len();
    }
    let mut last = vec![0u32; runs.len()];
    let mut size = vec![0u32; runs.len()];
    for (i, [y, from, to]) in runs.iter().enumerate() {
        let r = root(&mut parents, i as u32) as usize;
        last[r] = *y;
        size[r] += to - from;
    }
    let mut place = vec![u32::MAX; runs.len()];
    let mut found: Vec<Badge> = Vec::new();
    for (i, [y, from, to]) in runs.iter().enumerate() {
        let r = root(&mut parents, i as u32) as usize;
        let tall = (last[r] - runs[r][0] + 1) as usize;
        if !HEIGHT.contains(&tall) || (size[r] as usize) < MIN_WIDTH * tall / 3 {
            continue;
        }
        if place[r] == u32::MAX {
            place[r] = found.len() as u32;
            found.push(Badge { rows: Vec::new(), from: width, to: 0, filled: 0 });
        }
        found[place[r] as usize].add(*y as usize, *from as usize, *to as usize);
    }
    found.retain(Badge::is_box);
    found.sort_by_key(|b| std::cmp::Reverse((b.to - b.from) * b.rows.len()));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Frame, Rect};

    fn boxes(frame: &Frame) -> Vec<(usize, usize, usize, usize)> {
        let w = frame.width as usize;
        let pixels = frame.bgrx.as_chunks::<4>().0;
        badges(w, frame.height as usize, |y| &pixels[y * w..][..w])
            .iter()
            .map(|b| (b.from, b.rows[0].y, b.to, b.rows.len()))
            .collect()
    }

    #[test]
    fn finds_badges_side_by_side_and_inside_a_bar() {
        let mut frame = Frame::filled(300, 200, [20; 3]);
        frame.fill(&Rect::new(0, 80, 300, 40), [60; 3]);
        frame.fill(&Rect::new(50, 90, 40, 16), [90; 3]);
        frame.fill(&Rect::new(90, 90, 50, 16), [30, 160, 30]);
        assert_eq!(boxes(&frame), [(0, 80, 300, 40), (90, 90, 140, 16), (50, 90, 90, 16)]);
    }

    #[test]
    fn a_soft_gradient_is_one_badge() {
        let mut frame = Frame::filled(300, 100, [255; 3]);
        for i in 0..20 {
            frame.fill(&Rect::new(50, 40 + i, 60, 1), [100 - 2 * i as u8; 3]);
        }
        assert_eq!(boxes(&frame), [(50, 40, 110, 20)]);
    }

    #[test]
    fn pages_lines_and_letters_are_not_badges() {
        let mut frame = Frame::filled(300, 100, [255; 3]);
        frame.fill(&Rect::new(10, 10, 200, 2), [0; 3]);
        frame.fill(&Rect::new(10, 30, 4, 40), [0; 3]);
        frame.fill(&Rect::new(10, 66, 30, 4), [0; 3]);
        assert!(boxes(&frame).is_empty());
    }
}
