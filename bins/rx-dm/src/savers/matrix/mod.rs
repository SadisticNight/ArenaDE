#![forbid(unsafe_code)]

//! Lluvia digital estilo `xmatrix` (`xscreensaver`) en Rust puro sobre framebuffer.

mod glyphs;

use std::time::Duration;

use crate::core::{argb, Framebuffer, Screensaver};
use crate::savers::XorShift64;
use glyphs::{CELL_H, CELL_W, GLYPHS, GLYPH_H, GLYPH_W};

const TICK_MS: u64 = 40;
const PREWARM_TICKS: usize = 48;
const MAX_TICKS_PER_ADVANCE: usize = 2;
const HEAD_BRIGHTNESS: u8 = 31;
const TRAIL_PEAK_BRIGHTNESS: u8 = 26;

#[derive(Clone, Copy)]
struct Cell {
    glyph: u8,
    brightness: u8,
    dirty: bool,
}

#[derive(Clone, Copy)]
struct ColumnFeeder {
    head_row: usize,
    remaining: i16,
    throttle: u8,
    timer: u8,
    erasing: bool,
}

/// Salvapantallas estilo `xmatrix` con LUT de colores, cadencia fija y actualización por celdas sucias.
pub struct Matrix {
    width: u32,
    height: u32,
    cols: usize,
    rows: usize,
    background: u32,
    palette: [u32; 32],
    cells: Vec<Cell>,
    feeders: Vec<ColumnFeeder>,
    backing: Vec<u32>,
    rng: XorShift64,
    accum_ms: f32,
}

impl Matrix {
    pub fn new(width: u32, height: u32, background: u32) -> Self {
        let mut matrix = Self {
            width: 0,
            height: 0,
            cols: 0,
            rows: 0,
            background,
            palette: build_palette(background),
            cells: Vec::new(),
            feeders: Vec::new(),
            backing: Vec::new(),
            rng: XorShift64::new(0x4D41_5452_4958_5F31),
            accum_ms: 0.0,
        };
        matrix.rebuild_grid(width.max(1), height.max(1));
        matrix
    }

    fn rebuild_grid(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        self.cols = (width as usize) / CELL_W;
        self.rows = (height as usize) / CELL_H;
        self.accum_ms = 0.0;

        self.backing.resize((width as usize) * (height as usize), self.background);
        self.backing.fill(self.background);

        self.cells.clear();
        self.feeders.clear();

        if self.cols == 0 || self.rows == 0 {
            return;
        }

        self.cells.resize(
            self.cols * self.rows,
            Cell {
                glyph: 0,
                brightness: 0,
                dirty: false,
            },
        );

        let rows = self.rows;
        self.feeders.reserve(self.cols);
        for _ in 0..self.cols {
            let throttle = 1 + self.rng.next_usize(3) as u8;
            let erasing = self.rng.next_usize(2) == 0;
            let min_len = 6usize.min(rows);
            let max_len = rows.max(8);
            let remaining = (min_len + self.rng.next_usize(max_len - min_len + 1)) as i16;
            self.feeders.push(ColumnFeeder {
                head_row: self.rng.next_usize(rows),
                remaining,
                throttle,
                timer: 1 + self.rng.next_usize(throttle as usize) as u8,
                erasing,
            });
        }

        for _ in 0..PREWARM_TICKS {
            self.step_tick();
        }
        self.rasterize_dirty_cells();
    }

    fn step_tick(&mut self) {
        if self.cols == 0 || self.rows == 0 {
            return;
        }

        let cols = self.cols;
        let rows = self.rows;

        for col in 0..cols {
            let mut feeder = self.feeders[col];
            feeder.timer = feeder.timer.saturating_sub(1);
            if feeder.timer == 0 {
                feeder.timer = feeder.throttle;
                let prev_row = feeder.head_row;
                feeder.head_row = (feeder.head_row + 1) % rows;

                if !feeder.erasing {
                    let prev_idx = prev_row * cols + col;
                    if self.cells[prev_idx].brightness == HEAD_BRIGHTNESS {
                        self.cells[prev_idx].brightness = TRAIL_PEAK_BRIGHTNESS;
                        self.cells[prev_idx].dirty = true;
                    }

                    let head_idx = feeder.head_row * cols + col;
                    self.cells[head_idx] = Cell {
                        glyph: self.rng.next_usize(GLYPHS.len()) as u8,
                        brightness: HEAD_BRIGHTNESS,
                        dirty: true,
                    };
                } else {
                    let head_idx = feeder.head_row * cols + col;
                    if self.cells[head_idx].brightness != 0 {
                        self.cells[head_idx].brightness = 0;
                        self.cells[head_idx].dirty = true;
                    }
                }

                feeder.remaining -= 1;
                if feeder.remaining <= 0 {
                    feeder.erasing = !feeder.erasing;
                    let min_len = 6usize.min(rows);
                    let max_len = rows.max(8);
                    feeder.remaining =
                        (min_len + self.rng.next_usize(max_len - min_len + 1)) as i16;
                    feeder.throttle = 1 + self.rng.next_usize(3) as u8;
                    if !feeder.erasing && self.rng.next_usize(3) == 0 {
                        feeder.head_row = self.rng.next_usize(rows);
                    }
                }
            }
            self.feeders[col] = feeder;
        }

        // Decaimiento suave de estelas y mutación ocasional de glifos activos ("spinner").
        for cell in &mut self.cells {
            if cell.brightness > 0 && cell.brightness < HEAD_BRIGHTNESS {
                cell.brightness -= 1;
                if cell.brightness > 2 && self.rng.next_usize(64) == 0 {
                    cell.glyph = self.rng.next_usize(GLYPHS.len()) as u8;
                    cell.brightness = cell.brightness.saturating_add(3).min(28);
                }
                cell.dirty = true;
            }
        }
    }

    fn rasterize_dirty_cells(&mut self) {
        if self.cols == 0 || self.rows == 0 {
            return;
        }

        let fb_w = self.width as usize;
        let pad_x = (CELL_W - GLYPH_W) / 2;
        let pad_y = (CELL_H - GLYPH_H) / 2;

        for row in 0..self.rows {
            let base_y = row * CELL_H;
            for col in 0..self.cols {
                let idx = row * self.cols + col;
                let cell = self.cells[idx];
                if !cell.dirty {
                    continue;
                }
                self.cells[idx].dirty = false;

                let base_x = col * CELL_W;
                let fg = self.palette[cell.brightness as usize];

                if cell.brightness == 0 {
                    for dy in 0..CELL_H {
                        let start = (base_y + dy) * fb_w + base_x;
                        self.backing[start..start + CELL_W].fill(self.background);
                    }
                    continue;
                }

                let bitmap = &GLYPHS[cell.glyph as usize];
                for dy in 0..CELL_H {
                    let start = (base_y + dy) * fb_w + base_x;
                    let row_slice = &mut self.backing[start..start + CELL_W];
                    row_slice.fill(self.background);
                    if dy >= pad_y && dy < pad_y + GLYPH_H {
                        let bits = bitmap[dy - pad_y];
                        for dx in 0..GLYPH_W {
                            if (bits & (0x80 >> dx)) != 0 {
                                row_slice[pad_x + dx] = fg;
                            }
                        }
                    }
                }
            }
        }
    }
}

impl Screensaver for Matrix {
    fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if w != self.width || h != self.height {
            self.rebuild_grid(w, h);
        }
    }

    fn advance(&mut self, dt_secs: f32) -> bool {
        self.accum_ms += dt_secs.clamp(0.0, 0.1) * 1000.0;
        let tick = TICK_MS as f32;
        if self.accum_ms < tick {
            return false;
        }

        let mut steps = 0usize;
        while self.accum_ms >= tick && steps < MAX_TICKS_PER_ADVANCE {
            self.accum_ms -= tick;
            self.step_tick();
            steps += 1;
        }
        if self.accum_ms >= tick {
            self.accum_ms %= tick;
        }
        self.rasterize_dirty_cells();
        true
    }

    fn draw(&mut self, fb: &mut Framebuffer<'_>) {
        if fb.width != self.width || fb.height != self.height {
            self.resize(fb.width, fb.height);
        }
        let len = ((fb.width as usize) * (fb.height as usize))
            .min(fb.pixels.len())
            .min(self.backing.len());
        fb.pixels[..len].copy_from_slice(&self.backing[..len]);
    }

    fn next_frame_delay(&self) -> Option<Duration> {
        let remaining_ms = ((TICK_MS as f32) - self.accum_ms)
            .ceil()
            .clamp(4.0, TICK_MS as f32) as u64;
        Some(Duration::from_millis(remaining_ms))
    }
}

fn build_palette(background: u32) -> [u32; 32] {
    let mut palette = [background; 32];
    let bg_r = ((background >> 16) & 0xFF) as f32;
    let bg_g = ((background >> 8) & 0xFF) as f32;
    let bg_b = (background & 0xFF) as f32;

    for (idx, slot) in palette.iter_mut().enumerate().skip(1) {
        let (r, g, b, alpha) = match idx {
            1..=26 => {
                let t = idx as f32 / 26.0;
                let r = t * t * 32.0;
                let g = 32.0 + t * 223.0;
                let b = 8.0 + t * t * 94.0;
                (r, g, b, 0.20 + t * 0.80)
            }
            27..=30 => {
                let t = (idx - 26) as f32 / 4.0;
                (110.0 + t * 95.0, 255.0, 155.0 + t * 70.0, 1.0)
            }
            _ => (234.0, 255.0, 242.0, 1.0),
        };
        let out_r = (bg_r * (1.0 - alpha) + r * alpha).round().clamp(0.0, 255.0) as u8;
        let out_g = (bg_g * (1.0 - alpha) + g * alpha).round().clamp(0.0, 255.0) as u8;
        let out_b = (bg_b * (1.0 - alpha) + b * alpha).round().clamp(0.0, 255.0) as u8;
        *slot = argb(255, out_r, out_g, out_b);
    }
    palette
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_renders_and_advances_without_panics() {
        for (w, h) in [(320u32, 240u32), (333, 245), (10, 10), (1, 1)] {
            let mut buf = vec![0u32; (w * h) as usize];
            let mut saver = Matrix::new(w, h, 0xFF05_070E);
            let mut fb = Framebuffer::new(w, h, &mut buf);
            saver.draw(&mut fb);
            if w >= CELL_W as u32 && h >= CELL_H as u32 {
                assert!(buf.iter().any(|&p| p != 0xFF05_070E));
            }
            assert!(saver.advance(0.05));
            let mut fb2 = Framebuffer::new(w, h, &mut buf);
            saver.draw(&mut fb2);
        }
    }

    #[test]
    fn matrix_respects_tick_cadence() {
        let mut saver = Matrix::new(320, 240, 0xFF00_0000);
        assert!(!saver.advance(0.005));
        let delay = saver.next_frame_delay().expect("matrix has active timer");
        assert!(delay.as_millis() <= TICK_MS as u128);
        assert!(delay.as_millis() >= 30);
        assert!(saver.advance(0.05));
    }

    #[test]
    fn matrix_zero_alloc_growth_over_120_frames() {
        let mut saver = Matrix::new(640, 480, 0xFF05_070E);
        let mut buf = vec![0u32; 640 * 480];

        // Calentamiento inicial.
        for _ in 0..10 {
            let _ = saver.advance(0.04);
            let mut fb = Framebuffer::new(640, 480, &mut buf);
            saver.draw(&mut fb);
        }

        let cap_backing = saver.backing.capacity();
        let cap_cells = saver.cells.capacity();
        let cap_feeders = saver.feeders.capacity();

        for _ in 0..120 {
            let _ = saver.advance(0.04);
            let mut fb = Framebuffer::new(640, 480, &mut buf);
            saver.draw(&mut fb);
        }

        assert_eq!(saver.backing.capacity(), cap_backing);
        assert_eq!(saver.cells.capacity(), cap_cells);
        assert_eq!(saver.feeders.capacity(), cap_feeders);
    }

    #[test]
    fn matrix_resize_rebuilds_cleanly() {
        let mut saver = Matrix::new(320, 240, 0xFF05_070E);
        saver.resize(640, 360);
        assert_eq!(saver.width, 640);
        assert_eq!(saver.height, 360);
        assert_eq!(saver.backing.len(), 640 * 360);

        let mut buf = vec![0u32; 640 * 360];
        let mut fb = Framebuffer::new(640, 360, &mut buf);
        saver.draw(&mut fb);
        assert!(buf.iter().any(|&p| p != 0xFF05_070E));
    }
}
