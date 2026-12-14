#![forbid(unsafe_code)]

//! `rx-admin-user`: LXQt-parity Users & Groups manager (`lxqt-admin-user`)
//! reading `/etc/passwd` + `/etc/group` and applying changes via `pkexec`.

use std::path::Path;
use std::process::Stdio;

use core_arena::{ArenaVec, Bump, CycleArena, FixedSlotArena, InlineStr};
use core_ui::{
    run_xdg_app, ButtonVariant, ButtonWidget, CheckboxWidget, InputState, ListItem, ListWidget,
    RectWidget, SurfaceCanvas, TabBarWidget, TextAlign, TextEngine, TextInputWidget, Theme, UiRect,
    XdgAppHandler, XdgWindowConfig,
};

const WIN_W: u32 = 640;
const WIN_H: u32 = 460;
const MAX_USERS: usize = 128;
const MAX_GROUPS: usize = 256;

#[derive(Copy, Clone, Debug)]
struct UserSlot {
    name: InlineStr<32>,
    uid: u32,
    gid: u32,
    gecos: InlineStr<48>,
    home: InlineStr<64>,
    shell: InlineStr<48>,
}

#[derive(Copy, Clone, Debug)]
struct GroupSlot {
    name: InlineStr<32>,
    gid: u32,
    members: InlineStr<96>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum UserModalMode {
    None,
    CreateUser,
    ConfirmDelete(u32),
}

fn parse_passwd(raw: &str, out: &mut FixedSlotArena<UserSlot, MAX_USERS>) {
    out.clear();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let mut cols = t.split(':');
        let Some(name) = cols.next() else { continue };
        let Some(_pw) = cols.next() else { continue };
        let Some(uid_s) = cols.next() else { continue };
        let Some(gid_s) = cols.next() else { continue };
        let Some(gecos) = cols.next() else { continue };
        let Some(home) = cols.next() else { continue };
        let Some(shell) = cols.next() else { continue };
        let Ok(uid) = uid_s.parse::<u32>() else {
            continue;
        };
        let Ok(gid) = gid_s.parse::<u32>() else {
            continue;
        };
        let clean_gecos = gecos.split(',').next().unwrap_or(gecos).trim();
        let _ = out.insert(UserSlot {
            name: InlineStr::from_str_truncate(name.trim()),
            uid,
            gid,
            gecos: InlineStr::from_str_truncate(clean_gecos),
            home: InlineStr::from_str_truncate(home.trim()),
            shell: InlineStr::from_str_truncate(shell.trim()),
        });
    }
}

fn parse_group(raw: &str, out: &mut FixedSlotArena<GroupSlot, MAX_GROUPS>) {
    out.clear();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let mut cols = t.split(':');
        let Some(name) = cols.next() else { continue };
        let Some(_pw) = cols.next() else { continue };
        let Some(gid_s) = cols.next() else { continue };
        let members = cols.next().unwrap_or("");
        let Ok(gid) = gid_s.parse::<u32>() else {
            continue;
        };
        let _ = out.insert(GroupSlot {
            name: InlineStr::from_str_truncate(name.trim()),
            gid,
            members: InlineStr::from_str_truncate(members.trim()),
        });
    }
}

fn run_pkexec(executable: &str, args: &[&str]) -> Result<(), String> {
    let status = core_ui::security::privileged_command(Path::new(executable), None)
        .map_err(|e| e.to_string())?
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("pkexec error: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Operación cancelada o sin permisos".to_string())
    }
}

fn is_valid_username(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

struct AdminUserApp {
    tab: usize,
    users: FixedSlotArena<UserSlot, MAX_USERS>,
    groups: FixedSlotArena<GroupSlot, MAX_GROUPS>,
    show_system_users: bool,
    selected_user: usize,
    scroll_user: usize,
    selected_group: usize,
    scroll_group: usize,
    modal: UserModalMode,
    new_username: InlineStr<32>,
    new_fullname: InlineStr<48>,
    new_sudo: bool,
    modal_focus: usize,
    status_msg: InlineStr<96>,
}

impl AdminUserApp {
    fn new(live: bool) -> Self {
        let mut app = Self {
            tab: 0,
            users: FixedSlotArena::new(),
            groups: FixedSlotArena::new(),
            show_system_users: false,
            selected_user: 0,
            scroll_user: 0,
            selected_group: 0,
            scroll_group: 0,
            modal: UserModalMode::None,
            new_username: InlineStr::new(),
            new_fullname: InlineStr::new(),
            new_sudo: false,
            modal_focus: 0,
            status_msg: InlineStr::new(),
        };
        if live {
            app.reload();
        } else {
            parse_passwd(
                "root:x:0:0:root:/root:/bin/bash\ndemo:x:1000:1000:Usuario:/home/demo:/bin/zsh\n",
                &mut app.users,
            );
            parse_group("root:x:0:\nsudo:x:27:demo\ndemo:x:1000:\n", &mut app.groups);
        }
        app
    }

    fn reload(&mut self) {
        if let Ok(raw) = std::fs::read_to_string("/etc/passwd") {
            parse_passwd(&raw, &mut self.users);
        }
        if let Ok(raw) = std::fs::read_to_string("/etc/group") {
            parse_group(&raw, &mut self.groups);
        }
        self.selected_user = 0;
        self.scroll_user = 0;
    }

    fn user_groups_in<'a>(&self, username: &str, primary_gid: u32, bump: &'a Bump) -> &'a str {
        let mut buf = core_arena::ArenaString::new_in(bump);
        for (_, g) in self.groups.iter() {
            let is_primary = g.gid == primary_gid;
            let is_member = g.members.as_str().split(',').any(|m| m.trim() == username);
            if is_primary || is_member {
                if !buf.is_empty() {
                    buf.push_str(", ");
                }
                buf.push_str(g.name.as_str());
            }
        }
        if buf.is_empty() {
            "-"
        } else {
            buf.into_bump_str()
        }
    }
}

impl XdgAppHandler for AdminUserApp {
    fn frame(
        &mut self,
        canvas: &mut SurfaceCanvas,
        text: &mut TextEngine,
        input: &InputState,
        theme: &Theme,
        bump: &Bump,
    ) -> bool {
        if input.key_escape {
            if self.modal != UserModalMode::None {
                self.modal = UserModalMode::None;
                return true;
            }
            return false;
        }
        if input.key_tab {
            if self.modal == UserModalMode::CreateUser {
                self.modal_focus = (self.modal_focus + 1) % 2;
            } else {
                self.tab = (self.tab + 1) % 2;
            }
        }

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear_window(theme.bg_window);
        let root = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(root, theme.bg_window, theme.border).draw_surface(canvas, theme);

        let inner = root.inset(14.0);
        let (title_r, rest) = inner.split_top(26.0);
        canvas.draw_text(
            text,
            "Usuarios y Grupos del Sistema",
            title_r,
            theme.text_primary,
            theme.font_size + 2.0,
        );

        let (_, rest) = rest.split_top(6.0);
        let (tabs_r, rest) = rest.split_top(28.0);
        let tab_labels = ["Usuarios", "Grupos"];
        let tab_res =
            TabBarWidget::new(tabs_r, &tab_labels).show(canvas, text, input, theme, &mut self.tab);
        if tab_res.changed {
            self.modal = UserModalMode::None;
        }

        let (_, rest) = rest.split_top(8.0);

        if self.tab == 0 {
            let (opt_r, rest) = rest.split_top(24.0);
            if CheckboxWidget::new(opt_r, "Mostrar usuarios del sistema (UID < 1000)")
                .show(canvas, text, input, theme, &mut self.show_system_users)
                .toggled
            {
                self.selected_user = 0;
                self.scroll_user = 0;
            }

            let (_, rest) = rest.split_top(6.0);
            let main_h = (rest.h - 62.0).max(120.0);
            let (main_r, footer_r) = rest.split_top(main_h);
            let (left_r, right_r) = main_r.split_left(260.0);
            let (_, right_r) = right_r.split_left(10.0);

            let mut visible_users = ArenaVec::new_in(bump);
            {
                let mut items = ArenaVec::new_in(bump);
                for (_, u) in self.users.iter() {
                    if self.show_system_users || (u.uid >= 1000 && u.uid < 65534) {
                        visible_users.push(*u);
                        let uid_txt = CycleArena::alloc_fmt(bump, format_args!("UID {}", u.uid));
                        items.push(ListItem {
                            primary: u.name.as_str(),
                            secondary: Some(uid_txt),
                        });
                    }
                }

                let _ = ListWidget::new(left_r, &items).show(
                    canvas,
                    text,
                    input,
                    theme,
                    &mut self.selected_user,
                    &mut self.scroll_user,
                );
            }

            RectWidget::bordered(right_r, theme.bg_panel, theme.border).draw(canvas, theme);
            let detail = right_r.inset(10.0);

            let active_user = visible_users.get(self.selected_user).copied();
            match self.modal {
                UserModalMode::CreateUser => {
                    let (h_r, d_rest) = detail.split_top(24.0);
                    canvas.draw_text(
                        text,
                        "Crear nuevo usuario",
                        h_r,
                        theme.text_primary,
                        theme.font_size,
                    );
                    let (_, d_rest) = d_rest.split_top(8.0);
                    let (u_r, d_rest) = d_rest.split_top(30.0);
                    let _ = TextInputWidget {
                        rect: u_r,
                        placeholder: "Nombre de usuario (minúsculas)...",
                        password_mode: false,
                        focused: self.modal_focus == 0,
                    }
                    .show(
                        canvas,
                        text,
                        input,
                        theme,
                        bump,
                        &mut self.new_username,
                    );

                    let (_, d_rest) = d_rest.split_top(8.0);
                    let (f_r, d_rest) = d_rest.split_top(30.0);
                    let _ = TextInputWidget {
                        rect: f_r,
                        placeholder: "Nombre completo (opcional)...",
                        password_mode: false,
                        focused: self.modal_focus == 1,
                    }
                    .show(
                        canvas,
                        text,
                        input,
                        theme,
                        bump,
                        &mut self.new_fullname,
                    );

                    let (_, d_rest) = d_rest.split_top(8.0);
                    let (s_r, d_rest) = d_rest.split_top(24.0);
                    let _ = CheckboxWidget::new(s_r, "Añadir al grupo sudo").show(
                        canvas,
                        text,
                        input,
                        theme,
                        &mut self.new_sudo,
                    );

                    let (_, b_r) = d_rest.split_top(16.0);
                    let ok_r = UiRect::new(b_r.x, b_r.y, 110.0, 28.0);
                    let cancel_r = UiRect::new(b_r.x + 118.0, b_r.y, 100.0, 28.0);
                    if (ButtonWidget {
                        rect: ok_r,
                        label: "Crear",
                        variant: ButtonVariant::Accent,
                        focused: false,
                        disabled: !is_valid_username(self.new_username.as_str()),
                    })
                    .show(canvas, text, input, theme)
                    .clicked
                    {
                        let uname = self.new_username;
                        let fname = self.new_fullname;
                        let res = if fname.is_empty() {
                            run_pkexec(
                                "/usr/sbin/useradd",
                                &["-m", "-s", "/bin/bash", "--", uname.as_str()],
                            )
                        } else {
                            run_pkexec(
                                "/usr/sbin/useradd",
                                &[
                                    "-m",
                                    "-c",
                                    fname.as_str(),
                                    "-s",
                                    "/bin/bash",
                                    "--",
                                    uname.as_str(),
                                ],
                            )
                        };
                        match res {
                            Ok(()) => {
                                if self.new_sudo {
                                    let _ = run_pkexec(
                                        "/usr/sbin/usermod",
                                        &["-aG", "sudo", "--", uname.as_str()],
                                    );
                                }
                                self.status_msg =
                                    InlineStr::from_str_truncate("Usuario creado correctamente");
                                self.modal = UserModalMode::None;
                                self.new_username.clear();
                                self.new_fullname.clear();
                                self.reload();
                            }
                            Err(err) => {
                                self.status_msg = InlineStr::from_str_truncate(&err);
                            }
                        }
                    }
                    if (ButtonWidget {
                        rect: cancel_r,
                        label: "Cancelar",
                        variant: ButtonVariant::Normal,
                        focused: false,
                        disabled: false,
                    })
                    .show(canvas, text, input, theme)
                    .clicked
                    {
                        self.modal = UserModalMode::None;
                    }
                }
                UserModalMode::ConfirmDelete(target_uid) => {
                    let target_name = visible_users
                        .iter()
                        .find(|u| u.uid == target_uid)
                        .map(|u| u.name.as_str())
                        .unwrap_or("?");
                    let msg = CycleArena::alloc_fmt(
                        bump,
                        format_args!("¿Eliminar usuario '{target_name}' (UID {target_uid})?"),
                    );
                    let (m_r, d_rest) = detail.split_top(28.0);
                    canvas.draw_text(text, msg, m_r, theme.text_primary, theme.font_size);
                    let (_, b_r) = d_rest.split_top(12.0);
                    if (ButtonWidget {
                        rect: UiRect::new(b_r.x, b_r.y, 130.0, 28.0),
                        label: "Confirmar",
                        variant: ButtonVariant::Danger,
                        focused: false,
                        disabled: target_uid == 0,
                    })
                    .show(canvas, text, input, theme)
                    .clicked
                    {
                        match run_pkexec("/usr/sbin/userdel", &["--", target_name]) {
                            Ok(()) => {
                                self.status_msg = InlineStr::from_str_truncate("Usuario eliminado");
                                self.modal = UserModalMode::None;
                                self.reload();
                            }
                            Err(err) => {
                                self.status_msg = InlineStr::from_str_truncate(&err);
                            }
                        }
                    }
                    if (ButtonWidget {
                        rect: UiRect::new(b_r.x + 138.0, b_r.y, 100.0, 28.0),
                        label: "Cancelar",
                        variant: ButtonVariant::Normal,
                        focused: false,
                        disabled: false,
                    })
                    .show(canvas, text, input, theme)
                    .clicked
                    {
                        self.modal = UserModalMode::None;
                    }
                }
                UserModalMode::None => {
                    if let Some(u) = active_user {
                        let uid_gid = CycleArena::alloc_fmt(
                            bump,
                            format_args!("UID: {}   |   GID: {}", u.uid, u.gid),
                        );
                        let groups_txt = self.user_groups_in(u.name.as_str(), u.gid, bump);
                        let rows = [
                            ("Usuario:", u.name.as_str()),
                            (
                                "Nombre:",
                                if u.gecos.is_empty() {
                                    "-"
                                } else {
                                    u.gecos.as_str()
                                },
                            ),
                            ("IDs:", uid_gid),
                            ("Carpeta:", u.home.as_str()),
                            ("Shell:", u.shell.as_str()),
                            ("Grupos:", groups_txt),
                        ];
                        let mut cur = detail;
                        for (k, v) in rows {
                            let (r, next) = cur.split_top(22.0);
                            cur = next;
                            let (kr, vr) = r.split_left(84.0);
                            canvas.draw_text(
                                text,
                                k,
                                kr,
                                theme.text_secondary,
                                theme.font_size - 1.5,
                            );
                            canvas.draw_text(
                                text,
                                v,
                                vr,
                                theme.text_primary,
                                theme.font_size - 1.5,
                            );
                        }
                    } else {
                        canvas.draw_text(
                            text,
                            "Selecciona un usuario",
                            detail,
                            theme.text_secondary,
                            theme.font_size - 1.0,
                        );
                    }
                }
            }

            let (status_r, btn_r) = footer_r.split_top(22.0);
            canvas.draw_text(
                text,
                self.status_msg.as_str(),
                status_r,
                theme.text_secondary,
                theme.font_size - 1.5,
            );

            let (_, btns) = btn_r.split_top(6.0);
            if (ButtonWidget {
                rect: UiRect::new(btns.x, btns.y, 124.0, 30.0),
                label: "Nuevo usuario",
                variant: ButtonVariant::Accent,
                focused: false,
                disabled: false,
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                self.modal = UserModalMode::CreateUser;
                self.modal_focus = 0;
            }

            if (ButtonWidget {
                rect: UiRect::new(btns.x + 132.0, btns.y, 100.0, 30.0),
                label: "Eliminar",
                variant: ButtonVariant::Danger,
                focused: false,
                disabled: active_user.is_none_or(|u| u.uid == 0),
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                if let Some(u) = active_user {
                    self.modal = UserModalMode::ConfirmDelete(u.uid);
                }
            }

            if (ButtonWidget {
                rect: UiRect::new(btns.x + 240.0, btns.y, 96.0, 30.0),
                label: "Recargar",
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: false,
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                self.reload();
                self.status_msg = InlineStr::from_str_truncate("Lista actualizada");
            }

            if (ButtonWidget {
                rect: UiRect::new(btns.x + btns.w - 96.0, btns.y, 96.0, 30.0),
                label: "Cerrar",
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: false,
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                return false;
            }
        } else {
            let list_h = (rest.h - 42.0).max(120.0);
            let (list_r, footer_r) = rest.split_top(list_h);
            let mut items = ArenaVec::new_in(bump);
            for (_, g) in self.groups.iter() {
                let sec = if g.members.is_empty() {
                    CycleArena::alloc_fmt(bump, format_args!("GID {}", g.gid))
                } else {
                    CycleArena::alloc_fmt(
                        bump,
                        format_args!("GID {} — {}", g.gid, g.members.as_str()),
                    )
                };
                items.push(ListItem {
                    primary: g.name.as_str(),
                    secondary: Some(sec),
                });
            }
            let _ = ListWidget::new(list_r, &items).show(
                canvas,
                text,
                input,
                theme,
                &mut self.selected_group,
                &mut self.scroll_group,
            );
            let (_, btns) = footer_r.split_top(10.0);
            canvas.draw_text_aligned(
                text,
                "Esc: cerrar  |  Tab: cambiar pestaña",
                UiRect::new(btns.x, btns.y, btns.w - 104.0, 30.0),
                theme.text_secondary,
                theme.font_size - 2.0,
                theme.line_height,
                TextAlign::Left,
            );
            if (ButtonWidget {
                rect: UiRect::new(btns.x + btns.w - 96.0, btns.y, 96.0, 30.0),
                label: "Cerrar",
                variant: ButtonVariant::Normal,
                focused: false,
                disabled: false,
            })
            .show(canvas, text, input, theme)
            .clicked
            {
                return false;
            }
        }

        true
    }
}

fn run_self_test() {
    let theme = Theme::lxqt_dark();
    let mut app = AdminUserApp::new(false);
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(WIN_W, WIN_H).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    let baseline = arena.allocated_bytes();
    for _ in 0..100 {
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
    println!("rx-admin-user self-test ok");
}

pub fn run_main() {
    if core_arena::applet_args().any(|a| a == "--self-test") {
        run_self_test();
        return;
    }

    let app = AdminUserApp::new(true);
    let win_cfg = XdgWindowConfig {
        title: "Usuarios y Grupos — ArenaDE",
        app_id: "rx-admin-user",
        width: WIN_W,
        height: WIN_H,
        resizable: false,
    };
    if let Err(err) = run_xdg_app(win_cfg, app) {
        eprintln!("rx-admin-user: Wayland error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_passwd_and_group_entries() {
        let mut users = FixedSlotArena::new();
        parse_passwd(
            "root:x:0:0:root:/root:/bin/bash\ndemo:x:1000:1000:Usuario Demo,1,2,3:/home/demo:/bin/zsh\n",
            &mut users,
        );
        assert_eq!(users.len(), 2);
        let second = users.iter().nth(1).unwrap().1;
        assert_eq!(second.name.as_str(), "demo");
        assert_eq!(second.gecos.as_str(), "Usuario Demo");

        let mut groups = FixedSlotArena::new();
        parse_group("sudo:x:27:demo\n", &mut groups);
        assert_eq!(groups.len(), 1);
    }

    #[test]
    fn validates_usernames() {
        assert!(is_valid_username("alice_1"));
        assert!(!is_valid_username("Alice"));
        assert!(!is_valid_username(""));
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        run_self_test();
    }
}
