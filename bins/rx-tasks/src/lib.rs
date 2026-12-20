#![forbid(unsafe_code)]

//! `rx-tasks`: Administrador de tareas de rendimiento (`core-arena` + `core-ui`).

mod metrics;

use std::time::Duration;

use core_arena::{Bump, CycleArena};
use core_ui::{
    applet_command, run_xdg_app, ButtonVariant, ButtonWidget, ColorRgba, InputState, SurfaceCanvas,
    TextAlign, TextEngine, Theme, UiRect, WakeHandle, XdgAppHandler, XdgWindowConfig,
};

use metrics::{DiskMetrics, GpuMetrics, MemMetrics, NetMetrics, SystemTelemetry, TelemetryWorker};

const REFRESH_INTERVAL: Duration = Duration::from_millis(1000);
const SIDEBAR_CARD_H: f32 = 56.0;
const SIDEBAR_CARD_STEP: f32 = 60.0;

const COL_BG: ColorRgba = ColorRgba::rgba(28, 28, 28, 255);
const COL_SIDEBAR: ColorRgba = ColorRgba::rgba(32, 32, 32, 255);
const COL_CARD_SEL: ColorRgba = ColorRgba::rgba(50, 50, 50, 255);
const COL_CARD_HOV: ColorRgba = ColorRgba::rgba(42, 42, 42, 255);
const COL_BORDER: ColorRgba = ColorRgba::rgba(58, 58, 58, 255);
const COL_GRID: ColorRgba = ColorRgba::rgba(48, 48, 48, 255);
const COL_TEXT: ColorRgba = ColorRgba::rgba(242, 242, 242, 255);
const COL_MUTED: ColorRgba = ColorRgba::rgba(170, 170, 170, 255);

const COL_CPU_FILL: ColorRgba = ColorRgba::rgba(36, 158, 186, 120);
const COL_CPU_STROKE: ColorRgba = ColorRgba::rgba(62, 198, 228, 255);

const COL_MEM_FILL: ColorRgba = ColorRgba::rgba(108, 120, 206, 130);
const COL_MEM_STROKE: ColorRgba = ColorRgba::rgba(138, 152, 238, 255);

const COL_DISK_FILL: ColorRgba = ColorRgba::rgba(92, 168, 92, 110);
const COL_DISK_STROKE: ColorRgba = ColorRgba::rgba(116, 206, 116, 255);

const COL_NET_FILL: ColorRgba = ColorRgba::rgba(198, 92, 146, 115);
const COL_NET_STROKE: ColorRgba = ColorRgba::rgba(232, 122, 178, 255);

const COL_GPU_FILL: ColorRgba = ColorRgba::rgba(142, 118, 198, 125);
const COL_GPU_STROKE: ColorRgba = ColorRgba::rgba(172, 148, 232, 255);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ResourceId {
    Cpu,
    Memory,
    Disk(usize),
    Net(usize),
    Gpu(usize),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum HoverTarget {
    None,
    RunButton,
    SidebarCard(usize),
}

fn run_button_rect(w: f32) -> UiRect {
    UiRect::new((w - 178.0).max(240.0), 6.0, 166.0, 26.0)
}

fn sidebar_rect(h: f32) -> UiRect {
    UiRect::new(0.0, 39.0, 226.0, (h - 39.0).max(100.0))
}

struct TasksApp {
    telemetry: SystemTelemetry,
    worker: Option<TelemetryWorker>,
    selected: ResourceId,
    sidebar_scroll: f32,
    viewport: (f32, f32),
    should_exit: bool,
}

impl TasksApp {
    fn new(live: bool) -> Self {
        Self {
            telemetry: SystemTelemetry::new(),
            worker: live.then(|| TelemetryWorker::spawn(REFRESH_INTERVAL)),
            selected: ResourceId::Cpu,
            sidebar_scroll: 0.0,
            viewport: (1080.0, 660.0),
            should_exit: false,
        }
    }

    fn sidebar_max_scroll(&self, side_h: f32) -> f32 {
        let content_h = self.total_items() as f32 * SIDEBAR_CARD_STEP + 12.0;
        (content_h - side_h).max(0.0)
    }

    fn hover_target(&self, pt: (f32, f32)) -> HoverTarget {
        if run_button_rect(self.viewport.0).contains(pt.0, pt.1) {
            return HoverTarget::RunButton;
        }
        let side_r = sidebar_rect(self.viewport.1);
        if side_r.contains(pt.0, pt.1) && pt.0 >= side_r.x + 6.0 && pt.0 <= side_r.right() - 6.0 {
            let local_y = pt.1 - (side_r.y + 8.0 - self.sidebar_scroll);
            if local_y >= 0.0 {
                let idx = (local_y / SIDEBAR_CARD_STEP) as usize;
                let offset = local_y - idx as f32 * SIDEBAR_CARD_STEP;
                if idx < self.total_items() && offset <= SIDEBAR_CARD_H {
                    return HoverTarget::SidebarCard(idx);
                }
            }
        }
        HoverTarget::None
    }

    fn total_items(&self) -> usize {
        2 + self.telemetry.disks.len() + self.telemetry.nets.len() + self.telemetry.gpus.len()
    }

    fn nth_resource(&self, idx: usize) -> ResourceId {
        if idx == 0 {
            return ResourceId::Cpu;
        }
        if idx == 1 {
            return ResourceId::Memory;
        }
        let mut off = idx - 2;
        if off < self.telemetry.disks.len() {
            return ResourceId::Disk(off);
        }
        off -= self.telemetry.disks.len();
        if off < self.telemetry.nets.len() {
            return ResourceId::Net(off);
        }
        off -= self.telemetry.nets.len();
        if off < self.telemetry.gpus.len() {
            return ResourceId::Gpu(off);
        }
        ResourceId::Cpu
    }

    fn selected_index(&self) -> usize {
        match self.selected {
            ResourceId::Cpu => 0,
            ResourceId::Memory => 1,
            ResourceId::Disk(i) => 2 + i,
            ResourceId::Net(i) => 2 + self.telemetry.disks.len() + i,
            ResourceId::Gpu(i) => 2 + self.telemetry.disks.len() + self.telemetry.nets.len() + i,
        }
    }
}

fn fmt_kb_gb_in(kb: u64, bump: &Bump) -> &str {
    let gb = kb as f32 / (1024.0 * 1024.0);
    if gb >= 1.0 {
        CycleArena::alloc_fmt(bump, format_args!("{gb:.1} GB"))
    } else {
        let mb = kb as f32 / 1024.0;
        CycleArena::alloc_fmt(bump, format_args!("{mb:.0} MB"))
    }
}

fn fmt_bytes_cap_in(bytes: u64, bump: &Bump) -> &str {
    let tb = bytes as f64 / (1024.0 * 1024.0 * 1024.0 * 1024.0);
    if tb >= 1.0 {
        CycleArena::alloc_fmt(bump, format_args!("{tb:.1} TB"))
    } else {
        let gb = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        CycleArena::alloc_fmt(bump, format_args!("{gb:.1} GB"))
    }
}

fn fmt_bytes_rate_in(bps: f32, bump: &Bump) -> &str {
    if bps >= 1024.0 * 1024.0 {
        CycleArena::alloc_fmt(bump, format_args!("{:.1} MB/s", bps / (1024.0 * 1024.0)))
    } else {
        CycleArena::alloc_fmt(bump, format_args!("{:.0} KB/s", bps / 1024.0))
    }
}

fn fmt_net_rate_in(bps: f32, bump: &Bump) -> &str {
    if bps >= 1_000_000.0 {
        CycleArena::alloc_fmt(bump, format_args!("{:.1} Mbps", bps / 1_000_000.0))
    } else {
        CycleArena::alloc_fmt(bump, format_args!("{:.1} Kbps", bps / 1_000.0))
    }
}

fn fmt_net_short_in(bps: f32, bump: &Bump) -> &str {
    if bps >= 1_000_000.0 {
        CycleArena::alloc_fmt(bump, format_args!("{:.1}M", bps / 1_000_000.0))
    } else {
        CycleArena::alloc_fmt(bump, format_args!("{:.0}K", bps / 1_000.0))
    }
}

fn fmt_uptime_in(secs: u64, bump: &Bump) -> &str {
    let days = secs / 86400;
    let hrs = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    let s = secs % 60;
    CycleArena::alloc_fmt(bump, format_args!("{days}:{hrs:02}:{mins:02}:{s:02}"))
}

fn nice_ceiling(max_val: f32, min_floor: f32) -> f32 {
    let m = max_val.max(min_floor);
    let exp = m.log10().floor();
    let base = 10.0f32.powf(exp);
    let f = m / base;
    let nice = if f <= 1.0 {
        1.0
    } else if f <= 2.0 {
        2.0
    } else if f <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * base
}

fn slice_max(a: &[f32], b: &[f32]) -> f32 {
    let ma = a.iter().copied().fold(0.0f32, f32::max);
    let mb = b.iter().copied().fold(0.0f32, f32::max);
    ma.max(mb)
}

fn draw_chart_frame(canvas: &mut SurfaceCanvas, rect: UiRect, cols: usize, rows: usize) {
    canvas.fill_rect(rect, ColorRgba::rgba(22, 22, 22, 255));
    for c in 1..cols {
        let x = rect.x + rect.w * (c as f32 / cols as f32);
        canvas.draw_line(x, rect.y, x, rect.bottom(), 1.0, COL_GRID);
    }
    for r in 1..rows {
        let y = rect.y + rect.h * (r as f32 / rows as f32);
        canvas.draw_line(rect.x, y, rect.right(), y, 1.0, COL_GRID);
    }
    canvas.stroke_rect(rect, 1.0, COL_BORDER);
}

fn draw_kv_big(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
    val: &str,
) {
    canvas.draw_text_aligned(
        text,
        label,
        UiRect::new(x, y, w, 14.0),
        COL_MUTED,
        11.0,
        14.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        val,
        UiRect::new(x, y + 14.0, w, 22.0),
        COL_TEXT,
        17.0,
        21.0,
        TextAlign::Left,
    );
}

fn draw_kv_pair(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    rect: UiRect,
    label_w: f32,
    label: &str,
    val: &str,
) {
    canvas.draw_text_aligned(
        text,
        label,
        UiRect::new(rect.x, rect.y, label_w, 16.0),
        COL_MUTED,
        11.5,
        15.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        val,
        UiRect::new(rect.x + label_w, rect.y, (rect.w - label_w).max(20.0), 16.0),
        COL_TEXT,
        11.5,
        15.0,
        TextAlign::Left,
    );
}

struct SidebarCard<'a> {
    rect: UiRect,
    selected: bool,
    hovered: bool,
    samples: &'a [f32],
    max_val: f32,
    fill: ColorRgba,
    stroke: ColorRgba,
    title: &'a str,
    line1: &'a str,
    line2: &'a str,
}

fn draw_sidebar_card(canvas: &mut SurfaceCanvas, text: &mut TextEngine, c: SidebarCard<'_>) {
    if c.selected {
        canvas.fill_rounded_rect(c.rect, 5.0, COL_CARD_SEL);
        canvas.stroke_rounded_rect(c.rect, 5.0, 1.0, COL_BORDER);
    } else if c.hovered {
        canvas.fill_rounded_rect(c.rect, 5.0, COL_CARD_HOV);
    }

    let spark_r = UiRect::new(c.rect.x + 8.0, c.rect.y + 9.0, 56.0, 38.0);
    canvas.fill_rect(spark_r, ColorRgba::rgba(20, 20, 20, 255));
    canvas.draw_area_series(spark_r, c.samples, c.max_val, c.fill, c.stroke, 1.2);
    canvas.stroke_rect(spark_r, 1.0, c.stroke);

    let tx = spark_r.right() + 10.0;
    let tw = (c.rect.right() - tx - 6.0).max(20.0);
    canvas.draw_text_aligned_bold(
        text,
        c.title,
        UiRect::new(tx, c.rect.y + 7.0, tw, 16.0),
        COL_TEXT,
        12.5,
        15.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        c.line1,
        UiRect::new(tx, c.rect.y + 23.0, tw, 14.0),
        COL_MUTED,
        11.0,
        14.0,
        TextAlign::Left,
    );
    if !c.line2.is_empty() {
        canvas.draw_text_aligned(
            text,
            c.line2,
            UiRect::new(tx, c.rect.y + 36.0, tw, 14.0),
            COL_MUTED,
            10.5,
            13.0,
            TextAlign::Left,
        );
    }
}

fn draw_cpu_detail(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    r: UiRect,
    t: &SystemTelemetry,
    bump: &Bump,
) {
    let cpu = &t.cpu;
    canvas.draw_text_aligned_bold(
        text,
        "CPU",
        UiRect::new(r.x, r.y, 160.0, 30.0),
        COL_TEXT,
        22.0,
        28.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        cpu.model.as_str(),
        UiRect::new(r.x + 170.0, r.y + 6.0, (r.w - 170.0).max(80.0), 20.0),
        COL_TEXT,
        12.5,
        18.0,
        TextAlign::Right,
    );

    canvas.draw_text_aligned(
        text,
        "% de uso",
        UiRect::new(r.x, r.y + 32.0, 120.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        "100%",
        UiRect::new(r.right() - 80.0, r.y + 32.0, 80.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Right,
    );

    let chart_h = (r.h - 215.0).max(160.0);
    let chart_r = UiRect::new(r.x, r.y + 50.0, r.w, chart_h);
    draw_chart_frame(canvas, chart_r, 12, 8);
    canvas.draw_area_series(
        chart_r,
        &cpu.history,
        100.0,
        COL_CPU_FILL,
        COL_CPU_STROKE,
        1.8,
    );

    let axis_y = chart_r.bottom() + 4.0;
    canvas.draw_text_aligned(
        text,
        "60 segundos",
        UiRect::new(r.x, axis_y, 100.0, 14.0),
        COL_MUTED,
        10.5,
        14.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        "0",
        UiRect::new(r.right() - 40.0, axis_y, 40.0, 14.0),
        COL_MUTED,
        10.5,
        14.0,
        TextAlign::Right,
    );

    let sy = axis_y + 20.0;
    let uso_s = CycleArena::alloc_fmt(bump, format_args!("{:.0}%", cpu.usage_pct));
    let ghz_s = CycleArena::alloc_fmt(bump, format_args!("{:.2} GHz", cpu.cur_ghz));
    let proc_s = CycleArena::alloc_fmt(bump, format_args!("{}", cpu.processes));
    let thr_s = CycleArena::alloc_fmt(bump, format_args!("{}", cpu.threads));
    let up_s = fmt_uptime_in(cpu.uptime_secs, bump);

    draw_kv_big(canvas, text, r.x, sy, 82.0, "Uso", uso_s);
    draw_kv_big(canvas, text, r.x + 88.0, sy, 120.0, "Velocidad", ghz_s);
    draw_kv_big(canvas, text, r.x, sy + 44.0, 82.0, "Procesos", proc_s);
    draw_kv_big(
        canvas,
        text,
        r.x + 88.0,
        sy + 44.0,
        96.0,
        "Subprocesos",
        thr_s,
    );
    draw_kv_big(canvas, text, r.x, sy + 88.0, 180.0, "Tiempo activo", up_s);

    let rx = r.x + 250.0;
    let base_s = CycleArena::alloc_fmt(bump, format_args!("{:.2} GHz", cpu.base_ghz));
    let sock_s = CycleArena::alloc_fmt(bump, format_args!("{}", cpu.sockets));
    let core_s = CycleArena::alloc_fmt(bump, format_args!("{}", cpu.cores));
    let log_s = CycleArena::alloc_fmt(bump, format_args!("{}", cpu.logical));
    let virt_s = if cpu.virtualization {
        "Habilitado"
    } else {
        "Deshabilitado"
    };
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy, 265.0, 16.0),
        145.0,
        "Velocidad de base:",
        base_s,
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 18.0, 265.0, 16.0),
        145.0,
        "Sockets:",
        sock_s,
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 36.0, 265.0, 16.0),
        145.0,
        "Núcleos:",
        core_s,
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 54.0, 265.0, 16.0),
        145.0,
        "Procesadores lógicos:",
        log_s,
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 72.0, 265.0, 16.0),
        145.0,
        "Virtualización:",
        virt_s,
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 90.0, 265.0, 16.0),
        145.0,
        "Caché L1:",
        cpu.l1_cache.as_str(),
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 108.0, 265.0, 16.0),
        145.0,
        "Caché L2:",
        cpu.l2_cache.as_str(),
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 126.0, 265.0, 16.0),
        145.0,
        "Caché L3:",
        cpu.l3_cache.as_str(),
    );
}

fn draw_mem_detail(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    r: UiRect,
    mem: &MemMetrics,
    bump: &Bump,
) {
    canvas.draw_text_aligned_bold(
        text,
        "Memoria",
        UiRect::new(r.x, r.y, 200.0, 30.0),
        COL_TEXT,
        22.0,
        28.0,
        TextAlign::Left,
    );
    let tot_s = fmt_kb_gb_in(mem.total_kb, bump);
    canvas.draw_text_aligned(
        text,
        tot_s,
        UiRect::new(r.right() - 160.0, r.y + 6.0, 160.0, 20.0),
        COL_TEXT,
        13.0,
        18.0,
        TextAlign::Right,
    );

    canvas.draw_text_aligned(
        text,
        "Uso de memoria",
        UiRect::new(r.x, r.y + 32.0, 140.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        tot_s,
        UiRect::new(r.right() - 100.0, r.y + 32.0, 100.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Right,
    );

    let chart_h = (r.h - 255.0).max(140.0);
    let chart_r = UiRect::new(r.x, r.y + 50.0, r.w, chart_h);
    draw_chart_frame(canvas, chart_r, 12, 8);
    canvas.draw_area_series(
        chart_r,
        &mem.history,
        100.0,
        COL_MEM_FILL,
        COL_MEM_STROKE,
        1.8,
    );

    let axis_y = chart_r.bottom() + 4.0;
    canvas.draw_text_aligned(
        text,
        "60 segundos",
        UiRect::new(r.x, axis_y, 100.0, 14.0),
        COL_MUTED,
        10.5,
        14.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        "0",
        UiRect::new(r.right() - 40.0, axis_y, 40.0, 14.0),
        COL_MUTED,
        10.5,
        14.0,
        TextAlign::Right,
    );

    // Memory composition bar
    let comp_y = axis_y + 18.0;
    canvas.draw_text_aligned(
        text,
        "Composición de memoria",
        UiRect::new(r.x, comp_y, 180.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Left,
    );
    let bar_r = UiRect::new(r.x, comp_y + 18.0, r.w, 26.0);
    canvas.fill_rect(bar_r, ColorRgba::rgba(22, 22, 22, 255));
    if mem.total_kb > 0 {
        let used_w = bar_r.w * (mem.used_kb as f32 / mem.total_kb as f32).clamp(0.0, 1.0);
        if used_w >= 1.0 {
            canvas.fill_rect(UiRect::new(bar_r.x, bar_r.y, used_w, bar_r.h), COL_MEM_FILL);
            canvas.draw_line(
                bar_r.x + used_w,
                bar_r.y,
                bar_r.x + used_w,
                bar_r.bottom(),
                1.5,
                COL_MEM_STROKE,
            );
        }
        let cache_w = bar_r.w * (mem.cached_kb as f32 / mem.total_kb as f32).clamp(0.0, 1.0);
        let max_cw = (bar_r.w - used_w).max(0.0);
        let cw = cache_w.min(max_cw);
        if cw >= 1.0 {
            canvas.fill_rect(
                UiRect::new(bar_r.x + used_w, bar_r.y, cw, bar_r.h),
                ColorRgba::rgba(108, 120, 206, 55),
            );
        }
    }
    canvas.stroke_rect(bar_r, 1.0, COL_BORDER);

    let sy = bar_r.bottom() + 14.0;
    let used_s = fmt_kb_gb_in(mem.used_kb, bump);
    let avail_s = fmt_kb_gb_in(mem.avail_kb, bump);
    let cached_s = fmt_kb_gb_in(mem.cached_kb, bump);
    let comm_s = CycleArena::alloc_fmt(
        bump,
        format_args!(
            "{} / {}",
            fmt_kb_gb_in(mem.committed_kb, bump),
            fmt_kb_gb_in(mem.commit_limit_kb, bump)
        ),
    );
    let swap_s = CycleArena::alloc_fmt(
        bump,
        format_args!(
            "{} / {}",
            fmt_kb_gb_in(mem.swap_used_kb, bump),
            fmt_kb_gb_in(mem.swap_total_kb, bump)
        ),
    );
    let buf_s = fmt_kb_gb_in(mem.buffers_kb, bump);
    let slab_s = fmt_kb_gb_in(mem.slab_kb, bump);
    let act_s = fmt_kb_gb_in(mem.active_kb, bump);

    draw_kv_big(canvas, text, r.x, sy, 125.0, "En uso", used_s);
    draw_kv_big(canvas, text, r.x + 132.0, sy, 125.0, "Disponible", avail_s);
    draw_kv_big(canvas, text, r.x, sy + 44.0, 145.0, "Confirmada", comm_s);
    draw_kv_big(
        canvas,
        text,
        r.x + 152.0,
        sy + 44.0,
        125.0,
        "En caché",
        cached_s,
    );
    draw_kv_big(canvas, text, r.x, sy + 88.0, 160.0, "Swap", swap_s);

    let rx = r.x + 310.0;
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy, 260.0, 16.0),
        130.0,
        "Total física:",
        tot_s,
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 18.0, 260.0, 16.0),
        130.0,
        "Buffers:",
        buf_s,
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 36.0, 260.0, 16.0),
        130.0,
        "Slab kernel:",
        slab_s,
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 54.0, 260.0, 16.0),
        130.0,
        "Memoria activa:",
        act_s,
    );
}

fn draw_disk_detail(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    r: UiRect,
    idx: usize,
    disk: &DiskMetrics,
    bump: &Bump,
) {
    let title = CycleArena::alloc_fmt(bump, format_args!("Disco {idx} ({})", disk.dev.as_str()));
    canvas.draw_text_aligned_bold(
        text,
        title,
        UiRect::new(r.x, r.y, 260.0, 30.0),
        COL_TEXT,
        22.0,
        28.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        disk.model.as_str(),
        UiRect::new(r.x + 260.0, r.y + 6.0, (r.w - 260.0).max(80.0), 20.0),
        COL_TEXT,
        12.5,
        18.0,
        TextAlign::Right,
    );

    canvas.draw_text_aligned(
        text,
        "Tiempo de actividad",
        UiRect::new(r.x, r.y + 32.0, 150.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        "100%",
        UiRect::new(r.right() - 80.0, r.y + 32.0, 80.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Right,
    );

    let main_h = (r.h - 295.0).max(120.0);
    let main_r = UiRect::new(r.x, r.y + 50.0, r.w, main_h);
    draw_chart_frame(canvas, main_r, 12, 8);
    canvas.draw_area_series(
        main_r,
        &disk.active_history,
        100.0,
        COL_DISK_FILL,
        COL_DISK_STROKE,
        1.8,
    );

    let ax1_y = main_r.bottom() + 4.0;
    canvas.draw_text_aligned(
        text,
        "60 segundos",
        UiRect::new(r.x, ax1_y, 100.0, 14.0),
        COL_MUTED,
        10.5,
        14.0,
        TextAlign::Left,
    );

    let xfer_lbl_y = ax1_y + 18.0;
    let xfer_ceil = nice_ceiling(
        slice_max(&disk.read_history, &disk.write_history),
        100.0 * 1024.0,
    );
    let ceil_s = fmt_bytes_rate_in(xfer_ceil, bump);
    canvas.draw_text_aligned(
        text,
        "Velocidad de transferencia de disco",
        UiRect::new(r.x, xfer_lbl_y, 240.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        ceil_s,
        UiRect::new(r.right() - 100.0, xfer_lbl_y, 100.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Right,
    );

    let xfer_r = UiRect::new(r.x, xfer_lbl_y + 18.0, r.w, 64.0);
    draw_chart_frame(canvas, xfer_r, 12, 4);
    canvas.draw_area_series(
        xfer_r,
        &disk.read_history,
        xfer_ceil,
        COL_DISK_FILL,
        COL_DISK_STROKE,
        1.5,
    );
    canvas.draw_dashed_series(xfer_r, &disk.write_history, xfer_ceil, COL_DISK_STROKE, 4.0);

    let sy = xfer_r.bottom() + 22.0;
    let act_s = CycleArena::alloc_fmt(bump, format_args!("{:.0}%", disk.active_pct));
    let resp_s = CycleArena::alloc_fmt(bump, format_args!("{:.1} ms", disk.avg_resp_ms));
    let r_s = fmt_bytes_rate_in(disk.read_bps, bump);
    let w_s = fmt_bytes_rate_in(disk.write_bps, bump);
    let cap_s = fmt_bytes_cap_in(disk.capacity_bytes, bump);

    draw_kv_big(canvas, text, r.x, sy, 125.0, "Tiempo de actividad", act_s);
    draw_kv_big(
        canvas,
        text,
        r.x + 135.0,
        sy,
        155.0,
        "Tiempo promedio de resp.",
        resp_s,
    );
    draw_kv_big(
        canvas,
        text,
        r.x,
        sy + 44.0,
        125.0,
        "Velocidad de lectura",
        r_s,
    );
    draw_kv_big(
        canvas,
        text,
        r.x + 135.0,
        sy + 44.0,
        155.0,
        "Velocidad de escritura",
        w_s,
    );

    let rx = r.x + 310.0;
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy, 280.0, 16.0),
        130.0,
        "Capacidad:",
        cap_s,
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 18.0, 280.0, 16.0),
        130.0,
        "Dispositivo:",
        disk.dev.as_str(),
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 36.0, 280.0, 16.0),
        130.0,
        "Disco del sistema:",
        if disk.is_system { "Sí" } else { "No" },
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 54.0, 280.0, 16.0),
        130.0,
        "Tipo:",
        disk.kind.as_str(),
    );
}

fn draw_net_detail(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    r: UiRect,
    net: &NetMetrics,
    bump: &Bump,
) {
    let title = CycleArena::alloc_fmt(
        bump,
        format_args!("{} ({})", net.conn_type.as_str(), net.iface.as_str()),
    );
    canvas.draw_text_aligned_bold(
        text,
        title,
        UiRect::new(r.x, r.y, 280.0, 30.0),
        COL_TEXT,
        22.0,
        28.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        net.adapter.as_str(),
        UiRect::new(r.x + 280.0, r.y + 6.0, (r.w - 280.0).max(80.0), 20.0),
        COL_TEXT,
        12.5,
        18.0,
        TextAlign::Right,
    );

    let ceil = nice_ceiling(slice_max(&net.rx_history, &net.tx_history), 100_000.0);
    let ceil_s = fmt_net_rate_in(ceil, bump);
    canvas.draw_text_aligned(
        text,
        "Rendimiento",
        UiRect::new(r.x, r.y + 32.0, 140.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        ceil_s,
        UiRect::new(r.right() - 110.0, r.y + 32.0, 110.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Right,
    );

    let chart_h = (r.h - 210.0).max(160.0);
    let chart_r = UiRect::new(r.x, r.y + 50.0, r.w, chart_h);
    draw_chart_frame(canvas, chart_r, 12, 8);
    canvas.draw_area_series(
        chart_r,
        &net.rx_history,
        ceil,
        COL_NET_FILL,
        COL_NET_STROKE,
        1.8,
    );
    canvas.draw_dashed_series(chart_r, &net.tx_history, ceil, COL_NET_STROKE, 4.0);

    let axis_y = chart_r.bottom() + 4.0;
    canvas.draw_text_aligned(
        text,
        "60 segundos",
        UiRect::new(r.x, axis_y, 100.0, 14.0),
        COL_MUTED,
        10.5,
        14.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        "0",
        UiRect::new(r.right() - 40.0, axis_y, 40.0, 14.0),
        COL_MUTED,
        10.5,
        14.0,
        TextAlign::Right,
    );

    let sy = axis_y + 20.0;
    let tx_s = fmt_net_rate_in(net.tx_bps, bump);
    let rx_s = fmt_net_rate_in(net.rx_bps, bump);
    draw_kv_big(canvas, text, r.x, sy, 150.0, "Envío", tx_s);
    draw_kv_big(canvas, text, r.x, sy + 48.0, 150.0, "Recepción", rx_s);

    let rx = r.x + 190.0;
    let rw = (r.w - 195.0).max(285.0);
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy, rw, 16.0),
        145.0,
        "Nombre del adaptador:",
        net.iface.as_str(),
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 18.0, rw, 16.0),
        145.0,
        "Tipo de conexión:",
        net.conn_type.as_str(),
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 36.0, rw, 16.0),
        145.0,
        "Estado:",
        net.operstate.as_str(),
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 54.0, rw, 16.0),
        145.0,
        "Dirección IPv4:",
        net.ipv4.as_str(),
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 72.0, rw, 16.0),
        145.0,
        "Dirección IPv6:",
        net.ipv6.as_str(),
    );
}

fn draw_gpu_mini_chart(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    rect: UiRect,
    title: &str,
    pct: f32,
    samples: &[f32],
    bump: &Bump,
) {
    canvas.draw_text_aligned(
        text,
        title,
        UiRect::new(rect.x, rect.y, rect.w - 48.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Left,
    );
    let p_s = CycleArena::alloc_fmt(bump, format_args!("{:.0}%", pct));
    canvas.draw_text_aligned(
        text,
        p_s,
        UiRect::new(rect.right() - 48.0, rect.y, 48.0, 16.0),
        COL_MUTED,
        11.0,
        15.0,
        TextAlign::Right,
    );
    let cr = UiRect::new(rect.x, rect.y + 17.0, rect.w, (rect.h - 17.0).max(32.0));
    draw_chart_frame(canvas, cr, 6, 4);
    canvas.draw_area_series(cr, samples, 100.0, COL_GPU_FILL, COL_GPU_STROKE, 1.5);
}

fn draw_gpu_detail(
    canvas: &mut SurfaceCanvas,
    text: &mut TextEngine,
    r: UiRect,
    gpu: &GpuMetrics,
    bump: &Bump,
) {
    let title = CycleArena::alloc_fmt(bump, format_args!("GPU {}", gpu.index));
    canvas.draw_text_aligned_bold(
        text,
        title,
        UiRect::new(r.x, r.y, 160.0, 30.0),
        COL_TEXT,
        22.0,
        28.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        gpu.name.as_str(),
        UiRect::new(r.x + 170.0, r.y + 6.0, (r.w - 170.0).max(80.0), 20.0),
        COL_TEXT,
        12.5,
        18.0,
        TextAlign::Right,
    );

    let grid_top = r.y + 34.0;
    let half_w = (r.w - 14.0) * 0.5;
    let engine_h = ((r.h - 270.0) * 0.5).max(86.0);

    draw_gpu_mini_chart(
        canvas,
        text,
        UiRect::new(r.x, grid_top, half_w, engine_h),
        "3D",
        gpu.busy_pct,
        &gpu.busy_history,
        bump,
    );
    draw_gpu_mini_chart(
        canvas,
        text,
        UiRect::new(r.x + half_w + 14.0, grid_top, half_w, engine_h),
        "Copy",
        gpu.copy_pct,
        &gpu.copy_history,
        bump,
    );
    let row2_y = grid_top + engine_h + 8.0;
    draw_gpu_mini_chart(
        canvas,
        text,
        UiRect::new(r.x, row2_y, half_w, engine_h),
        "Video Encode",
        gpu.encode_pct,
        &gpu.encode_history,
        bump,
    );
    draw_gpu_mini_chart(
        canvas,
        text,
        UiRect::new(r.x + half_w + 14.0, row2_y, half_w, engine_h),
        "Video Decode",
        gpu.decode_pct,
        &gpu.decode_history,
        bump,
    );

    let vram_y = row2_y + engine_h + 10.0;
    let vram_tot_s = fmt_bytes_cap_in(gpu.vram_total_bytes, bump);
    canvas.draw_text_aligned(
        text,
        "Uso de memoria de GPU dedicada",
        UiRect::new(r.x, vram_y, 240.0, 15.0),
        COL_MUTED,
        11.0,
        14.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        vram_tot_s,
        UiRect::new(r.right() - 80.0, vram_y, 80.0, 15.0),
        COL_MUTED,
        11.0,
        14.0,
        TextAlign::Right,
    );
    let vram_r = UiRect::new(r.x, vram_y + 16.0, r.w, 34.0);
    draw_chart_frame(canvas, vram_r, 12, 2);
    canvas.draw_area_series(
        vram_r,
        &gpu.vram_history,
        100.0,
        COL_GPU_FILL,
        COL_GPU_STROKE,
        1.5,
    );

    let sh_y = vram_r.bottom() + 8.0;
    let sh_tot_s = fmt_bytes_cap_in(gpu.shared_total_bytes, bump);
    canvas.draw_text_aligned(
        text,
        "Uso de memoria de GPU compartida",
        UiRect::new(r.x, sh_y, 240.0, 15.0),
        COL_MUTED,
        11.0,
        14.0,
        TextAlign::Left,
    );
    canvas.draw_text_aligned(
        text,
        sh_tot_s,
        UiRect::new(r.right() - 80.0, sh_y, 80.0, 15.0),
        COL_MUTED,
        11.0,
        14.0,
        TextAlign::Right,
    );
    let sh_r = UiRect::new(r.x, sh_y + 16.0, r.w, 34.0);
    draw_chart_frame(canvas, sh_r, 12, 2);
    canvas.draw_area_series(
        sh_r,
        &gpu.shared_history,
        100.0,
        COL_GPU_FILL,
        COL_GPU_STROKE,
        1.5,
    );

    let sy = sh_r.bottom() + 14.0;
    let uso_s = CycleArena::alloc_fmt(bump, format_args!("{:.0}%", gpu.busy_pct));
    let vram_s = CycleArena::alloc_fmt(
        bump,
        format_args!(
            "{} / {}",
            fmt_bytes_cap_in(gpu.vram_used_bytes, bump),
            vram_tot_s
        ),
    );
    let sh_s = CycleArena::alloc_fmt(
        bump,
        format_args!(
            "{} / {}",
            fmt_bytes_cap_in(gpu.shared_used_bytes, bump),
            sh_tot_s
        ),
    );
    let temp_s = match gpu.temp_c {
        Some(t) => CycleArena::alloc_fmt(bump, format_args!("{t} °C")),
        None => "-",
    };

    draw_kv_big(canvas, text, r.x, sy, 90.0, "Uso", uso_s);
    draw_kv_big(
        canvas,
        text,
        r.x + 100.0,
        sy,
        155.0,
        "Memoria dedicada",
        vram_s,
    );
    draw_kv_big(
        canvas,
        text,
        r.x,
        sy + 42.0,
        155.0,
        "Memoria compartida",
        sh_s,
    );
    draw_kv_big(
        canvas,
        text,
        r.x + 165.0,
        sy + 42.0,
        90.0,
        "Temperatura",
        temp_s,
    );

    let rx = r.x + 275.0;
    let rw = (r.w - 280.0).max(235.0);
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy, rw, 16.0),
        115.0,
        "Controlador:",
        gpu.driver.as_str(),
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 18.0, rw, 16.0),
        115.0,
        "Ubicación física:",
        gpu.pci_slot.as_str(),
    );
    draw_kv_pair(
        canvas,
        text,
        UiRect::new(rx, sy + 36.0, rw, 16.0),
        115.0,
        "Modelo:",
        gpu.name.as_str(),
    );
}

impl XdgAppHandler for TasksApp {
    fn uses_window_material(&self) -> bool {
        false
    }

    fn on_resize(&mut self, width: u32, height: u32) {
        self.viewport = (width as f32, height as f32);
        let max_scroll = self.sidebar_max_scroll(sidebar_rect(self.viewport.1).h);
        self.sidebar_scroll = self.sidebar_scroll.clamp(0.0, max_scroll);
    }

    fn set_waker(&mut self, waker: WakeHandle) {
        if let Some(worker) = &self.worker {
            worker.set_waker(waker);
        }
    }

    fn poll_background(&mut self) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        if let Some(snap) = worker.poll() {
            self.telemetry = snap;
            true
        } else {
            false
        }
    }

    fn motion_redraw(&self, old: (f32, f32), new: (f32, f32)) -> bool {
        self.hover_target(old) != self.hover_target(new)
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if self.should_exit || input.key_escape {
            return false;
        }
        match input.captured_shortcut.as_str() {
            "Control+Q" => return false,
            "F5" | "Control+R" => {
                if let Some(worker) = &self.worker {
                    worker.request_refresh();
                }
            }
            _ => {}
        }

        let total_items = self.total_items();
        if total_items > 0 && (input.key_up || input.key_down) {
            let cur = self.selected_index();
            let next = if input.key_up {
                cur.saturating_sub(1)
            } else {
                (cur + 1).min(total_items - 1)
            };
            self.selected = self.nth_resource(next);
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        self.viewport = (w, h);
        canvas.clear_window(COL_BG);
        canvas.stroke_rect(UiRect::new(0.0, 0.0, w, h), 1.0, COL_BORDER);

        // Top header bar
        let header_r = UiRect::new(0.0, 0.0, w, 38.0);
        canvas.fill_rect(header_r, COL_SIDEBAR);
        canvas.draw_line(0.0, 38.0, w, 38.0, 1.0, COL_BORDER);
        canvas.draw_text_aligned_bold(
            text,
            "Rendimiento",
            UiRect::new(14.0, 6.0, 220.0, 26.0),
            COL_TEXT,
            15.0,
            20.0,
            TextAlign::Left,
        );

        let run_btn_r = run_button_rect(w);
        if (ButtonWidget {
            rect: run_btn_r,
            label: "Ejecutar nueva tarea",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            let _ = applet_command("rx-runner").spawn();
        }

        // Left sidebar
        let side_r = sidebar_rect(h);
        canvas.fill_rect(side_r, COL_SIDEBAR);
        canvas.draw_line(side_r.right(), 39.0, side_r.right(), h, 1.0, COL_BORDER);

        let max_scroll = self.sidebar_max_scroll(side_r.h);
        if side_r.contains(input.pointer_pos.0, input.pointer_pos.1) && input.scroll_delta_y != 0.0
        {
            self.sidebar_scroll =
                (self.sidebar_scroll + input.scroll_delta_y * 28.0).clamp(0.0, max_scroll);
        } else {
            self.sidebar_scroll = self.sidebar_scroll.clamp(0.0, max_scroll);
        }

        let mut cy = side_r.y + 8.0 - self.sidebar_scroll;
        for idx in 0..total_items {
            let res_id = self.nth_resource(idx);
            let card_r = UiRect::new(side_r.x + 6.0, cy, side_r.w - 12.0, SIDEBAR_CARD_H);
            cy += SIDEBAR_CARD_STEP;
            if card_r.bottom() < side_r.y || card_r.y > side_r.bottom() {
                continue;
            }
            let is_sel = self.selected == res_id;
            let hovered = card_r.contains(input.pointer_pos.0, input.pointer_pos.1);
            if hovered && input.pointer_just_released {
                self.selected = res_id;
            }

            match res_id {
                ResourceId::Cpu => {
                    let l1 = CycleArena::alloc_fmt(
                        bump,
                        format_args!(
                            "{:.0}% {:.2} GHz",
                            self.telemetry.cpu.usage_pct, self.telemetry.cpu.cur_ghz
                        ),
                    );
                    draw_sidebar_card(
                        canvas,
                        text,
                        SidebarCard {
                            rect: card_r,
                            selected: is_sel,
                            hovered,
                            samples: &self.telemetry.cpu.history,
                            max_val: 100.0,
                            fill: COL_CPU_FILL,
                            stroke: COL_CPU_STROKE,
                            title: "CPU",
                            line1: l1,
                            line2: "",
                        },
                    );
                }
                ResourceId::Memory => {
                    let l1 = CycleArena::alloc_fmt(
                        bump,
                        format_args!(
                            "{}/{} ({:.0}%)",
                            fmt_kb_gb_in(self.telemetry.mem.used_kb, bump),
                            fmt_kb_gb_in(self.telemetry.mem.total_kb, bump),
                            self.telemetry.mem.usage_pct
                        ),
                    );
                    draw_sidebar_card(
                        canvas,
                        text,
                        SidebarCard {
                            rect: card_r,
                            selected: is_sel,
                            hovered,
                            samples: &self.telemetry.mem.history,
                            max_val: 100.0,
                            fill: COL_MEM_FILL,
                            stroke: COL_MEM_STROKE,
                            title: "Memoria",
                            line1: l1,
                            line2: "",
                        },
                    );
                }
                ResourceId::Disk(di) => {
                    let d = &self.telemetry.disks[di];
                    let t_s = CycleArena::alloc_fmt(
                        bump,
                        format_args!("Disco {di} ({})", d.dev.as_str()),
                    );
                    let l2 = CycleArena::alloc_fmt(bump, format_args!("{:.0}%", d.active_pct));
                    draw_sidebar_card(
                        canvas,
                        text,
                        SidebarCard {
                            rect: card_r,
                            selected: is_sel,
                            hovered,
                            samples: &d.active_history,
                            max_val: 100.0,
                            fill: COL_DISK_FILL,
                            stroke: COL_DISK_STROKE,
                            title: t_s,
                            line1: d.kind.as_str(),
                            line2: l2,
                        },
                    );
                }
                ResourceId::Net(ni) => {
                    let n = &self.telemetry.nets[ni];
                    let l2 = CycleArena::alloc_fmt(
                        bump,
                        format_args!(
                            "E: {} R: {}",
                            fmt_net_short_in(n.tx_bps, bump),
                            fmt_net_short_in(n.rx_bps, bump)
                        ),
                    );
                    let ceil = nice_ceiling(slice_max(&n.rx_history, &n.tx_history), 100_000.0);
                    draw_sidebar_card(
                        canvas,
                        text,
                        SidebarCard {
                            rect: card_r,
                            selected: is_sel,
                            hovered,
                            samples: &n.rx_history,
                            max_val: ceil,
                            fill: COL_NET_FILL,
                            stroke: COL_NET_STROKE,
                            title: n.conn_type.as_str(),
                            line1: n.iface.as_str(),
                            line2: l2,
                        },
                    );
                }
                ResourceId::Gpu(gi) => {
                    let g = &self.telemetry.gpus[gi];
                    let t_s = CycleArena::alloc_fmt(bump, format_args!("GPU {gi}"));
                    let l2 = match g.temp_c {
                        Some(tc) => CycleArena::alloc_fmt(
                            bump,
                            format_args!("{:.0}% ({tc} °C)", g.busy_pct),
                        ),
                        None => CycleArena::alloc_fmt(bump, format_args!("{:.0}%", g.busy_pct)),
                    };
                    draw_sidebar_card(
                        canvas,
                        text,
                        SidebarCard {
                            rect: card_r,
                            selected: is_sel,
                            hovered,
                            samples: &g.busy_history,
                            max_val: 100.0,
                            fill: COL_GPU_FILL,
                            stroke: COL_GPU_STROKE,
                            title: t_s,
                            line1: g.name.as_str(),
                            line2: l2,
                        },
                    );
                }
            }
        }

        // Right detail pane
        let detail_r = UiRect::new(
            side_r.right() + 18.0,
            52.0,
            (w - side_r.right() - 36.0).max(200.0),
            (h - 66.0).max(200.0),
        );

        match self.selected {
            ResourceId::Cpu => draw_cpu_detail(canvas, text, detail_r, &self.telemetry, bump),
            ResourceId::Memory => {
                draw_mem_detail(canvas, text, detail_r, &self.telemetry.mem, bump);
            }
            ResourceId::Disk(di) => {
                if let Some(d) = self.telemetry.disks.get(di) {
                    draw_disk_detail(canvas, text, detail_r, di, d, bump);
                }
            }
            ResourceId::Net(ni) => {
                if let Some(n) = self.telemetry.nets.get(ni) {
                    draw_net_detail(canvas, text, detail_r, n, bump);
                }
            }
            ResourceId::Gpu(gi) => {
                if let Some(g) = self.telemetry.gpus.get(gi) {
                    draw_gpu_detail(canvas, text, detail_r, g, bump);
                }
            }
        }

        true
    }
}

fn run_self_test() {
    let app = TasksApp::new(false);
    assert_eq!(app.total_items(), 2);
    assert!(metrics::parse_proc_stat_cpu("cpu  100 10 20 500 5 0 0 0 0 0").is_some());
    println!("rx-tasks self-test ok");
}

pub fn run_main() {
    for arg in core_arena::applet_args() {
        if arg == "--self-test" {
            run_self_test();
            return;
        }
    }

    let app = TasksApp::new(true);
    let win_cfg = XdgWindowConfig {
        title: "Administrador de tareas — ArenaDE",
        app_id: "rx-tasks",
        width: 1080,
        height: 660,
        resizable: true,
    };
    if let Err(err) = run_xdg_app(win_cfg, app) {
        eprintln!("rx-tasks: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_arena::InlineStr;
    use metrics::HISTORY_LEN;

    #[test]
    fn parses_proc_telemetry_samples() {
        let (tot, idle) = metrics::parse_proc_stat_cpu("cpu  100 0 50 800 50 0 0 0 0 0").unwrap();
        assert_eq!(tot, 1000);
        assert_eq!(idle, 850);

        let mut mem = MemMetrics::default();
        metrics::parse_proc_meminfo(
            "MemTotal: 16000000 kB\nMemAvailable: 6000000 kB\nCached: 2000000 kB\n",
            &mut mem,
        );
        assert_eq!(mem.total_kb, 16_000_000);
        assert_eq!(mem.used_kb, 10_000_000);

        let (dname, ios, rs, ws, io_ms, w_ms) =
            metrics::parse_diskstats_line("   8       0 sda 10 0 100 20 5 0 40 10 0 15 30")
                .unwrap();
        assert_eq!(dname, "sda");
        assert_eq!(ios, 15);
        assert_eq!(rs, 100);
        assert_eq!(ws, 40);
        assert_eq!(io_ms, 15);
        assert_eq!(w_ms, 30);

        let (iface, rx, tx) =
            metrics::parse_proc_net_dev_line("  eth0: 12345 10 0 0 0 0 0 0 67890 20 0 0 0 0 0 0")
                .unwrap();
        assert_eq!(iface, "eth0");
        assert_eq!(rx, 12345);
        assert_eq!(tx, 67890);
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        let mut app = TasksApp::new(false);
        app.telemetry.cpu.history = [25.0; HISTORY_LEN];
        app.telemetry.mem.total_kb = 16 * 1024 * 1024;
        app.telemetry.mem.used_kb = 9 * 1024 * 1024;
        app.telemetry.mem.history = [56.0; HISTORY_LEN];
        let mut disk = DiskMetrics::from_test();
        disk.dev = InlineStr::from_str_truncate("sda");
        disk.model = InlineStr::from_str_truncate("Samsung SSD");
        disk.kind = InlineStr::from_str_truncate("SSD");
        disk.capacity_bytes = 512 * 1024 * 1024 * 1024;
        disk.is_system = true;
        disk.active_pct = 12.0;
        disk.avg_resp_ms = 1.5;
        disk.read_bps = 1024.0 * 1024.0;
        disk.write_bps = 512.0 * 1024.0;
        disk.active_history = [12.0; HISTORY_LEN];
        disk.read_history = [1024.0 * 1024.0; HISTORY_LEN];
        disk.write_history = [512.0 * 1024.0; HISTORY_LEN];
        app.telemetry.disks.push(disk);
        let mut net = NetMetrics::from_test();
        net.iface = InlineStr::from_str_truncate("eth0");
        net.conn_type = InlineStr::from_str_truncate("Ethernet");
        net.adapter = InlineStr::from_str_truncate("virtio_net");
        net.operstate = InlineStr::from_str_truncate("up");
        net.ipv4 = InlineStr::from_str_truncate("10.0.2.15");
        net.ipv6 = InlineStr::from_str_truncate("::1");
        net.rx_bps = 48_000.0;
        net.tx_bps = 72_000.0;
        net.rx_history = [48_000.0; HISTORY_LEN];
        net.tx_history = [72_000.0; HISTORY_LEN];
        app.telemetry.nets.push(net);
        app.telemetry.gpus.push(GpuMetrics {
            index: 0,
            name: InlineStr::from_str_truncate("RTX 3050"),
            driver: InlineStr::from_str_truncate("nvidia"),
            pci_slot: InlineStr::from_str_truncate("0000:01:00.0"),
            busy_pct: 40.0,
            copy_pct: 0.0,
            encode_pct: 60.0,
            decode_pct: 0.0,
            busy_history: [40.0; HISTORY_LEN],
            copy_history: [0.0; HISTORY_LEN],
            encode_history: [60.0; HISTORY_LEN],
            decode_history: [0.0; HISTORY_LEN],
            vram_used_bytes: 2 * 1024 * 1024 * 1024,
            vram_total_bytes: 8 * 1024 * 1024 * 1024,
            vram_history: [25.0; HISTORY_LEN],
            shared_used_bytes: 0,
            shared_total_bytes: 8 * 1024 * 1024 * 1024,
            shared_history: [0.0; HISTORY_LEN],
            temp_c: Some(42),
        });

        let mut canvas = SurfaceCanvas::new(1080, 660).expect("canvas");
        let mut text = TextEngine::new();
        let theme = Theme::default();
        let input = InputState::new();
        let mut arena = CycleArena::new();

        let views = [
            ResourceId::Cpu,
            ResourceId::Memory,
            ResourceId::Disk(0),
            ResourceId::Net(0),
            ResourceId::Gpu(0),
        ];

        for v in views {
            app.selected = v;
            for _ in 0..3 {
                arena.scope(|bump| {
                    assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
                });
            }
        }

        let baseline_cap = arena.allocated_bytes();
        for i in 0..100 {
            app.selected = views[i % views.len()];
            arena.scope(|bump| {
                assert!(app.frame(&mut canvas, &mut text, &input, &theme, bump));
            });
        }
        assert_eq!(arena.allocated_bytes(), baseline_cap);
    }

    #[test]
    fn uses_window_material_is_disabled() {
        let app = TasksApp::new(false);
        assert!(!app.uses_window_material());
    }

    #[test]
    fn motion_redraw_ignores_same_region_and_chart_area() {
        let app = TasksApp::new(false);
        assert!(!app.motion_redraw((450.0, 220.0), (680.0, 340.0)));
        assert!(!app.motion_redraw((40.0, 60.0), (140.0, 90.0)));
        assert!(app.motion_redraw((40.0, 60.0), (40.0, 120.0)));
        assert!(app.motion_redraw((450.0, 220.0), (950.0, 18.0)));
    }

    #[test]
    fn idle_poll_background_coalesces_and_does_not_retrigger_redraw() {
        let mut app = TasksApp::new(false);
        let (worker, _rx) = TelemetryWorker::new_for_test();
        let mut snap1 = SystemTelemetry::new();
        snap1.cpu.usage_pct = 12.0;
        let mut snap2 = SystemTelemetry::new();
        snap2.cpu.usage_pct = 48.0;
        worker.push_test_snapshot(snap1);
        worker.push_test_snapshot(snap2);
        app.worker = Some(worker);

        assert!(app.poll_background());
        assert_eq!(app.telemetry.cpu.usage_pct, 48.0);
        assert!(!app.poll_background());
    }
}
