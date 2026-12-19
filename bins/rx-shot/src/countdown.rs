//! Cancellable capture delay; wakes once per second instead of polling or blocking the UI.
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use core_arena::{Bump, CycleArena};
use core_ui::{
    run_xdg_app, ButtonVariant, ButtonWidget, InputState, SurfaceCanvas, TextAlign, TextEngine,
    Theme, UiRect, XdgAppHandler, XdgWindowConfig,
};

struct Countdown {
    seconds: u64,
    deadline: Option<Instant>,
    completed: Rc<Cell<bool>>,
    next_tick: Option<Instant>,
}

fn seconds_remaining(deadline: Instant, now: Instant) -> u64 {
    let remaining = deadline.saturating_duration_since(now);
    remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0)
}

impl XdgAppHandler for Countdown {
    fn next_timer_timeout(&self) -> Option<Duration> {
        self.next_tick
            .map(|tick| tick.saturating_duration_since(Instant::now()))
    }

    fn on_timer_ready(&mut self) -> bool {
        self.next_tick = self
            .deadline
            .map(|deadline| (Instant::now() + Duration::from_secs(1)).min(deadline));
        true
    }

    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            return false;
        }
        if self.deadline.is_none() {
            let now = Instant::now();
            self.deadline = Some(now + Duration::from_secs(self.seconds));
            self.next_tick = Some(now + Duration::from_secs(1));
        }
        let remaining = self
            .deadline
            .map_or(self.seconds, |d| seconds_remaining(d, Instant::now()));
        if remaining == 0 {
            self.completed.set(true);
            return false;
        }
        canvas.clear_window(theme.bg_window);
        let w = canvas.width() as f32;
        let label = CycleArena::alloc_fmt(bump, format_args!("Recorte en {remaining} s"));
        canvas.draw_text_aligned(
            text,
            label,
            UiRect::new(12.0, 16.0, w - 24.0, 40.0),
            theme.text_primary,
            24.0,
            32.0,
            TextAlign::Center,
        );
        canvas.draw_text_aligned(
            text,
            "Prepará la pantalla. Esc para cancelar.",
            UiRect::new(12.0, 62.0, w - 24.0, 24.0),
            theme.text_secondary,
            12.0,
            18.0,
            TextAlign::Center,
        );
        !(ButtonWidget {
            rect: UiRect::new((w - 110.0) * 0.5, 100.0, 110.0, 32.0),
            label: "Cancelar",
            variant: ButtonVariant::Normal,
            focused: true,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
    }
}

pub fn wait_for_capture(seconds: u64) -> Result<bool, String> {
    if seconds == 0 {
        return Ok(true);
    }
    let completed = Rc::new(Cell::new(false));
    let app = Countdown {
        seconds,
        deadline: None,
        completed: completed.clone(),
        next_tick: None,
    };
    run_xdg_app(
        XdgWindowConfig {
            title: "Recortes — temporizador",
            app_id: "rx-shot-countdown",
            width: 360,
            height: 150,
            resizable: false,
        },
        app,
    )
    .map_err(|e| format!("No se pudo mostrar el temporizador: {e}"))?;
    Ok(completed.get())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_can_be_cancelled_and_only_completes_when_expired() {
        let completed = Rc::new(Cell::new(false));
        let mut app = Countdown {
            seconds: 3,
            deadline: None,
            completed: completed.clone(),
            next_tick: None,
        };
        let mut canvas = SurfaceCanvas::new(360, 150).unwrap();
        let mut text = TextEngine::new();
        let theme = Theme::lxqt_dark();
        let mut arena = CycleArena::new();
        assert!(arena.scope(|bump| app.frame(
            &mut canvas,
            &mut text,
            &InputState::new(),
            &theme,
            bump
        )));
        assert!(app.next_timer_timeout().is_some());
        let cancel = InputState {
            key_escape: true,
            ..InputState::new()
        };
        assert!(!arena.scope(|bump| app.frame(&mut canvas, &mut text, &cancel, &theme, bump)));
        assert!(!completed.get());
        app.deadline = Some(Instant::now());
        assert!(!arena.scope(|bump| app.frame(
            &mut canvas,
            &mut text,
            &InputState::new(),
            &theme,
            bump
        )));
        assert!(completed.get());
    }

    #[test]
    fn countdown_rounds_up_and_finishes_at_deadline() {
        let start = Instant::now();
        for seconds in [3, 5, 10] {
            let deadline = start + Duration::from_secs(seconds);
            assert_eq!(seconds_remaining(deadline, start), seconds);
            assert_eq!(
                seconds_remaining(deadline, start + Duration::from_millis(999)),
                seconds
            );
            assert_eq!(
                seconds_remaining(deadline, start + Duration::from_secs(1)),
                seconds - 1
            );
            assert_eq!(seconds_remaining(deadline, deadline), 0);
            assert_eq!(
                seconds_remaining(deadline, deadline + Duration::from_secs(1)),
                0
            );
        }
    }
}
