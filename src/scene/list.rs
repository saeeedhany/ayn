use super::Scene;
use crate::Rect;
use crate::style::Style;

const LIST_ROWS: usize = 12;
const LIST_WIDTH: i32 = 44;

#[derive(Default)]
pub struct List {
    pub rows: Vec<(String, usize)>,
    pub chosen: usize,
    pub status: Option<String>,
}

impl Scene {
    pub fn set_list(&mut self, list: Option<List>) {
        self.list = list;
    }

    pub fn panel(&self) -> Rect {
        self.panel
    }

    pub(super) fn panel_edge(&self) -> i32 {
        self.config.border.max(1)
    }

    pub(super) fn place_panel(&self) -> Rect {
        let Some(list) = &self.list else {
            return Rect::default();
        };
        let bar = self.bar;
        let lines = list.rows.len().min(LIST_ROWS) + usize::from(list.status.is_some());
        let height = lines as i32 * bar.h;
        let below = bar.y - self.monitor.y < self.monitor.bottom() - bar.bottom();
        let edge = self.panel_edge();
        let y = if below { bar.bottom() + edge } else { bar.y - edge - height };
        let width = bar.w.min(LIST_WIDTH * self.font_height);
        Rect::new(bar.x, y, width, height).intersect(&self.monitor.grow(-edge))
    }

    pub(super) fn draw_list(&mut self) {
        let panel = self.panel;
        let Some(list) = self.list.take().filter(|_| !panel.is_empty()) else {
            return;
        };
        let Style { background, foreground, border, accent } = self.style;
        self.mark(&panel.grow(self.panel_edge()));
        self.canvas.fill(&panel.grow(self.panel_edge()), border);
        self.canvas.fill(&panel, background);
        let (pad, tall) = (self.font_height / 2, self.bar.h);
        let first = (list.chosen + 1).saturating_sub(LIST_ROWS);
        let mut row = Rect::new(panel.x, panel.y, panel.w, tall);
        for (i, (name, count)) in list.rows.iter().enumerate().skip(first).take(LIST_ROWS) {
            let ink = if i == list.chosen { self.ink_on_accent() } else { foreground };
            if i == list.chosen {
                self.canvas.fill(&row.intersect(&panel), accent);
            }
            let inner = Rect::new(row.x + pad, row.y, row.w - 2 * pad, row.h).intersect(&panel);
            let raster = self.text.raster_line(&count.to_string(), 0, self.size, tall);
            let x = inner.right() - raster.width;
            self.canvas.blend(&raster, x, row.y, ink, &inner);
            let room = Rect::new(inner.x, inner.y, (x - 2 * pad - inner.x).max(0), inner.h);
            let raster = self.text.raster_line(name, 0, self.size, tall);
            self.canvas.blend(&raster, room.x, row.y, ink, &room);
            row.y += tall;
        }
        if let Some(status) = &list.status {
            let raster = self.text.raster_line(status, 0, self.size, tall);
            let room = Rect::new(row.x + pad, row.y, row.w - 2 * pad, row.h).intersect(&panel);
            self.canvas.blend(&raster, room.x, row.y, foreground, &room);
        }
        self.list = Some(list);
    }
}
