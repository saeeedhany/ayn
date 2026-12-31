use zeroize::Zeroizing;

use crate::badge::badges;
use crate::{Frame, Rect};

const CELL: usize = 4;
const BINS: usize = 32;
const EVEN: u8 = 6;
const REACH: usize = 2;
const AROUND: (usize, usize) = (3, 1);
const CONTRAST: (usize, usize) = (4, 2);
const FAINTEST: f32 = 24.0;

type Color = [u8; 3];

#[derive(Clone, Copy)]
struct Cell {
    low: Color,
    high: Color,
    count: [u8; BINS],
    sum: [[u16; 3]; BINS],
}

impl Cell {
    const EMPTY: Self =
        Self { low: [255; 3], high: [0; 3], count: [0; BINS], sum: [[0; 3]; BINS] };

    fn add(&mut self, color: Color) {
        let [b, g, r] = color.map(u32::from);
        let bin = (b * 29 + g * 150 + r * 77) as usize >> 11;
        self.count[bin] += 1;
        for c in 0..3 {
            self.low[c] = self.low[c].min(color[c]);
            self.high[c] = self.high[c].max(color[c]);
            self.sum[bin][c] += color[c] as u16;
        }
    }

    fn alike(&self, other: &Self) -> bool {
        (0..3).all(|c| {
            self.high[c].max(other.high[c]) - self.low[c].min(other.low[c]) <= EVEN
        })
    }

    fn middle(&self) -> Color {
        [0, 1, 2].map(|c| self.low[c].midpoint(self.high[c]))
    }
}

struct Grid {
    columns: usize,
    rows: usize,
}

impl Grid {
    fn around(&self, at: usize, (x, y): (usize, usize)) -> impl Iterator<Item = usize> + Clone + use<> {
        let columns = self.columns;
        let (column, row) = (at % columns, at / columns);
        let across = column.saturating_sub(x)..(column + x + 1).min(columns);
        let down = row.saturating_sub(y)..(row + y + 1).min(self.rows);
        down.flat_map(move |j| across.clone().map(move |i| j * columns + i))
    }
}

fn common(cells: &[Cell], area: impl Iterator<Item = usize> + Clone) -> Color {
    let mut total = [0u32; BINS];
    for i in area.clone() {
        for (t, n) in total.iter_mut().zip(cells[i].count) {
            *t += n as u32;
        }
    }
    let bin = (0..BINS).max_by_key(|b| total[*b]).unwrap_or(0);
    let mut sum = [0u32; 3];
    for i in area {
        for (s, n) in sum.iter_mut().zip(cells[i].sum[bin]) {
            *s += n as u32;
        }
    }
    sum.map(|s| (s / total[bin].max(1)) as u8)
}

fn backgrounds(cells: &[Cell], grid: &Grid) -> Zeroizing<Vec<[Color; 2]>> {
    let plain: Vec<bool> = (0..cells.len())
        .map(|i| {
            cells[i].alike(&cells[i])
                && grid.around(i, (1, 1)).all(|o| cells[i].alike(&cells[o]))
        })
        .collect();
    let smooth: Vec<bool> = (0..cells.len())
        .map(|i| {
            let joins = |o: usize| plain[o] && cells[i].alike(&cells[o]);
            cells[i].alike(&cells[i]) && grid.around(i, (REACH, REACH)).any(joins)
        })
        .collect();
    let colors = |i: usize| {
        if smooth[i] {
            return [cells[i].middle(); 2];
        }
        let main = common(cells, grid.around(i, AROUND));
        let apart = |o: &usize| {
            let color = cells[*o].middle();
            (0..3).map(|c| color[c].abs_diff(main[c]) as u32).sum::<u32>()
        };
        let beside = grid.around(i, (1, 1)).filter(|o| smooth[*o]).max_by_key(apart);
        [main, beside.map_or(main, |o| cells[o].middle())]
    };
    Zeroizing::new((0..cells.len()).map(colors).collect())
}

fn contrast(p: &[u8; 4], back: Color) -> f32 {
    let apart = |c: usize| (p[c] as f32 - back[c] as f32).powi(2);
    ((apart(0) + apart(1) + apart(2)) / 3.0).sqrt()
}

pub fn level(frame: &Frame, area: Rect) -> Zeroizing<Vec<f32>> {
    let (w, h) = (area.w as usize, area.h as usize);
    let grid = Grid { columns: w.div_ceil(CELL), rows: h.div_ceil(CELL) };
    let stride = frame.width as usize * 4;
    let row = |y: usize| {
        let start = (area.y as usize + y) * stride + area.x as usize * 4;
        frame.bgrx[start..][..w * 4].as_chunks::<4>().0
    };
    let mut cells = vec![Cell::EMPTY; grid.columns * grid.rows];
    for y in 0..h {
        for (x, p) in row(y).iter().enumerate() {
            cells[y / CELL * grid.columns + x / CELL].add([p[0], p[1], p[2]]);
        }
    }
    let base = backgrounds(&cells, &grid);
    cells.fill(Cell::EMPTY);
    let mut out = Zeroizing::new(Vec::with_capacity(w * h));
    let mut peak = vec![FAINTEST; base.len()];
    for y in 0..h {
        for (x, p) in row(y).iter().enumerate() {
            let i = y / CELL * grid.columns + x / CELL;
            let [main, beside] = base[i];
            out.push(contrast(p, main).min(contrast(p, beside)));
        }
    }
    for badge in badges(w, h, row) {
        let (left, right) = (badge.from.saturating_sub(1), (badge.to + 1).min(w));
        let (top, bottom) = (badge.rows[0].y, badge.rows[badge.rows.len() - 1].y);
        for y in top.saturating_sub(1)..(bottom + 2).min(h) {
            out[y * w..][left..right].fill(0.0);
        }
        for line in &badge.rows {
            let pixels = &row(line.y)[line.from..line.to];
            let [b, g, r, _] = row(line.y)[line.inside];
            for (v, p) in out[line.y * w + line.from..].iter_mut().zip(pixels) {
                *v = contrast(p, [b, g, r]);
            }
        }
    }
    for (at, v) in out.iter().enumerate() {
        let i = at / w / CELL * grid.columns + at % w / CELL;
        peak[i] = peak[i].max(*v);
    }
    let strongest: Vec<f32> = (0..peak.len())
        .map(|i| grid.around(i, CONTRAST).fold(FAINTEST, |t, o| t.max(peak[o])))
        .collect();
    for (at, v) in out.iter_mut().enumerate() {
        let i = at / w / CELL * grid.columns + at % w / CELL;
        *v = 255.0 - *v * 255.0 / strongest[i];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(v: &[f32], x: usize, y: usize) -> f32 {
        v[y * 200 + x]
    }

    #[test]
    fn faint_marks_on_any_background_turn_black_on_white() {
        for (back, ink) in [
            ([255; 3], [184; 3]),
            ([112, 184, 255], [255; 3]),
            ([23, 17, 13], [114, 100, 90]),
        ] {
            let mut frame = Frame::filled(200, 100, back);
            frame.fill(&Rect::new(100, 50, 2, 12), ink);
            let v = level(&frame, frame.bounds());
            assert!(at(&v, 100, 55) < 5.0);
            assert!(at(&v, 104, 55) > 250.0 && at(&v, 20, 20) > 250.0);
        }
    }

    #[test]
    fn boxes_next_to_each_other_both_become_white() {
        let mut frame = Frame::filled(200, 100, [255; 3]);
        frame.fill(&Rect::new(40, 20, 100, 60), [30, 20, 20]);
        frame.fill(&Rect::new(90, 45, 2, 10), [90; 3]);
        let v = level(&frame, frame.bounds());
        assert!(at(&v, 20, 50) > 250.0 && at(&v, 60, 50) > 250.0);
        assert!(at(&v, 46, 50) > 250.0);
        assert!(at(&v, 90, 50) < 5.0);
    }

    #[test]
    fn a_tight_badge_leaves_only_its_letters() {
        for (page, badge) in [([23, 17, 13], [246, 111, 31]), ([255; 3], [54, 134, 35])] {
            let mut frame = Frame::filled(200, 100, page);
            frame.fill(&Rect::new(41, 30, 60, 14), badge);
            frame.fill(&Rect::new(44, 31, 2, 12), [255; 3]);
            frame.fill(&Rect::new(96, 31, 2, 12), [255; 3]);
            let v = level(&frame, frame.bounds());
            for y in 20..54 {
                for x in 30..112 {
                    let ink = (31..43).contains(&y) && [44, 45, 96, 97].contains(&x);
                    assert_eq!(at(&v, x, y) < 128.0, ink, "{x} {y}");
                }
            }
        }
    }

    #[test]
    fn odd_sizes_and_offsets_stay_in_bounds() {
        let frame = Frame::filled(33, 17, [9; 3]);
        for area in [Rect::new(0, 0, 1, 1), Rect::new(30, 14, 3, 3), frame.bounds()] {
            let v = level(&frame, area);
            assert_eq!(v.len(), (area.w * area.h) as usize);
            assert!(v.iter().all(|p| *p > 250.0));
        }
    }
}
