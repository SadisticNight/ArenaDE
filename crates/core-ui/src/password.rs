//! Shared Wayland password prompt dialog for `rx-polkit`, `rx-sudo`, and `rx-askpass`.

use std::cell::RefCell;
use std::rc::Rc;

use core_arena::{Bump, InlineStr};

use crate::input::InputState;
use crate::theme::{Theme, UiRect};
use crate::wayland::{run_xdg_app, XdgAppHandler, XdgWindowConfig};
use crate::widgets::{ButtonVariant, ButtonWidget, RectWidget, TextInputWidget};
use crate::{SurfaceCanvas, TextEngine};

/// Overwrites an `InlineStr` buffer with NUL bytes before clearing it.
pub fn wipe_inline_secret<const N: usize>(buf: &mut InlineStr<N>) {
    buf.clear();
    while buf.push_char('\0') {}
    buf.clear();
}

/// Configuration for [`prompt_password_xdg`].
#[derive(Clone, Debug)]
pub struct PasswordPromptConfig<'a> {
    pub app_id: &'a str,
    pub window_title: &'a str,
    pub heading: &'a str,
    pub message: &'a str,
    pub subtitle: &'a str,
    pub placeholder: &'a str,
    pub confirm_label: &'a str,
}

struct PasswordDialogApp<const MASK: char> {
    heading: InlineStr<64>,
    message: InlineStr<160>,
    subtitle: InlineStr<160>,
    placeholder: InlineStr<48>,
    confirm_label: InlineStr<32>,
    password: InlineStr<128>,
    focus_idx: usize,
    submitted: Rc<RefCell<Option<InlineStr<128>>>>,
}

impl<const MASK: char> PasswordDialogApp<MASK> {
    fn cancel_and_wipe(&mut self) {
        wipe_inline_secret(&mut self.password);
        *self.submitted.borrow_mut() = None;
    }

    fn accept_and_wipe(&mut self) {
        *self.submitted.borrow_mut() = Some(self.password);
        wipe_inline_secret(&mut self.password);
    }
}

impl<const MASK: char> XdgAppHandler for PasswordDialogApp<MASK> {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            self.cancel_and_wipe();
            return false;
        }
        if input.key_tab {
            self.focus_idx = (self.focus_idx + 1) % 3;
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear(theme.bg_window);
        let panel = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(panel, theme.bg_window, theme.border).draw(canvas, theme);

        let inner = panel.inset(14.0);
        let (title_r, rest) = inner.split_top(24.0);
        canvas.draw_text(
            text,
            self.heading.as_str(),
            title_r,
            theme.text_primary,
            theme.font_size + 1.0,
        );

        let (msg_r, rest) = rest.split_top(24.0);
        canvas.draw_text(
            text,
            self.message.as_str(),
            msg_r,
            theme.text_secondary,
            theme.font_size - 1.0,
        );

        let (sub_r, rest) = rest.split_top(22.0);
        if !self.subtitle.is_empty() {
            canvas.draw_text(
                text,
                self.subtitle.as_str(),
                sub_r,
                theme.text_secondary,
                theme.font_size - 1.5,
            );
        }

        let (_, rest) = rest.split_top(8.0);
        let (input_r, rest) = rest.split_top(34.0);
        let pw_res = TextInputWidget {
            rect: input_r,
            placeholder: self.placeholder.as_str(),
            password_mode: true,
            focused: self.focus_idx == 0,
        }
        .show_with_password_mask::<128, MASK>(
            canvas,
            text,
            input,
            theme,
            bump,
            &mut self.password,
        );
        if pw_res.clicked {
            self.focus_idx = 0;
        }
        if pw_res.submitted {
            self.accept_and_wipe();
            return false;
        }

        let (_, btn_row) = rest.split_top(16.0);
        let btn_w = 116.0;
        let btn_h = 34.0;
        let cancel_r = UiRect::new(
            btn_row.x + btn_row.w - btn_w * 2.0 - 8.0,
            btn_row.y,
            btn_w,
            btn_h,
        );
        let auth_r = UiRect::new(btn_row.x + btn_row.w - btn_w, btn_row.y, btn_w, btn_h);

        let cancel_res = ButtonWidget {
            rect: cancel_r,
            label: "Cancelar",
            variant: ButtonVariant::Normal,
            focused: self.focus_idx == 2,
            disabled: false,
        }
        .show(canvas, text, input, theme);
        if cancel_res.clicked {
            self.cancel_and_wipe();
            return false;
        }

        let auth_res = ButtonWidget {
            rect: auth_r,
            label: self.confirm_label.as_str(),
            variant: ButtonVariant::Accent,
            focused: self.focus_idx == 1,
            disabled: false,
        }
        .show(canvas, text, input, theme);
        if auth_res.clicked {
            self.accept_and_wipe();
            return false;
        }

        true
    }
}

/// Opens a Wayland XDG password dialog and returns the entered secret, or `None` if cancelled.
pub fn prompt_password_xdg(
    cfg: &PasswordPromptConfig<'_>,
) -> Result<Option<InlineStr<128>>, String> {
    prompt_password_xdg_with_mask::<'•'>(cfg)
}

/// Opens a password dialog with the requested masking character.
pub fn prompt_password_xdg_with_mask<const MASK: char>(
    cfg: &PasswordPromptConfig<'_>,
) -> Result<Option<InlineStr<128>>, String> {
    let submitted = Rc::new(RefCell::new(None));
    let app = PasswordDialogApp::<MASK> {
        heading: InlineStr::from_str_truncate(cfg.heading),
        message: InlineStr::from_str_truncate(cfg.message),
        subtitle: InlineStr::from_str_truncate(cfg.subtitle),
        placeholder: InlineStr::from_str_truncate(cfg.placeholder),
        confirm_label: InlineStr::from_str_truncate(cfg.confirm_label),
        password: InlineStr::new(),
        focus_idx: 0,
        submitted: Rc::clone(&submitted),
    };
    let win_cfg = XdgWindowConfig {
        app_id: cfg.app_id,
        title: cfg.window_title,
        width: 440,
        height: 204,
        resizable: false,
    };
    run_xdg_app(win_cfg, app).map_err(|err| format!("{err}"))?;
    let mut out = submitted.borrow_mut().take();
    if let Some(ref mut pw) = out {
        // Caller is responsible for wiping `pw` via `wipe_inline_secret` after use.
        let _ = pw;
    }
    Ok(out)
}
