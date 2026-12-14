#![forbid(unsafe_code)]

//! `rx-mount`: UDisks2 removable-device tray daemon (`ksni`) + one-click mount/open popup (`core-ui`).

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use core_arena::{ArenaVec, Bump, CycleArena, FixedSlotArena, InlineStr};
use core_ui::{
    run_layer_app, Anchor, ArenaConfig, ButtonVariant, ButtonWidget, InputState,
    KeyboardInteractivity, Layer, LayerAppHandler, LayerSurfaceConfig, ListItem, ListWidget,
    RectWidget, SurfaceCanvas, TextEngine, Theme, UiRect,
};
use ksni::blocking::TrayMethods;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedObjectPath, Value};
use zbus::MatchRule;

const MAX_VOLUMES: usize = 16;
pub const POLL_FALLBACK_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct RemovableVolumeSlot {
    object_path: InlineStr<128>,
    device: InlineStr<48>,
    label: InlineStr<64>,
    fstype: InlineStr<24>,
    mount_point: InlineStr<128>,
    size_bytes: u64,
    removable: bool,
}

impl RemovableVolumeSlot {
    fn is_mounted(&self) -> bool {
        !self.mount_point.is_empty()
    }

    fn display_name(&self) -> &str {
        if !self.label.is_empty() {
            self.label.as_str()
        } else {
            self.device
                .as_str()
                .rsplit('/')
                .next()
                .unwrap_or(self.device.as_str())
        }
    }
}

#[derive(Debug)]
struct MountState {
    volumes: FixedSlotArena<RemovableVolumeSlot, MAX_VOLUMES>,
}

impl MountState {
    fn new() -> Self {
        Self {
            volumes: FixedSlotArena::new(),
        }
    }

    fn mounted_count(&self) -> usize {
        self.volumes.iter().filter(|(_, v)| v.is_mounted()).count()
    }

    fn summary_in<'a>(&self, bump: &'a Bump) -> &'a str {
        let total = self.volumes.len();
        if total == 0 {
            return "USB: Sin dispositivos";
        }
        let mounted = self.mounted_count();
        if total == 1 {
            if let Some((_, first)) = self.volumes.iter().next() {
                if first.is_mounted() {
                    return CycleArena::alloc_fmt(
                        bump,
                        format_args!("USB: {} (Montado)", first.display_name()),
                    );
                }
                return CycleArena::alloc_fmt(bump, format_args!("USB: {}", first.display_name()));
            }
        }
        CycleArena::alloc_fmt(bump, format_args!("USB: {total} disp. ({mounted} mont.)"))
    }
}

fn decode_c_bytes<const N: usize>(bytes: &[u8]) -> InlineStr<N> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let text = String::from_utf8_lossy(&bytes[..end]);
    InlineStr::from_str_truncate(text.as_ref())
}

fn is_system_mount_point(mp: &str) -> bool {
    matches!(
        mp,
        "/" | "/boot"
            | "/boot/efi"
            | "/home"
            | "/usr"
            | "/var"
            | "/tmp"
            | "/proc"
            | "/sys"
            | "/dev"
            | "[SWAP]"
    )
}

fn should_include_volume(
    device: &str,
    id_usage: &str,
    hint_ignore: bool,
    hint_system: bool,
    drive_removable: bool,
    bus: &str,
    mount_point: &str,
) -> bool {
    if hint_ignore || id_usage != "filesystem" {
        return false;
    }
    if device.starts_with("/dev/loop")
        || device.starts_with("/dev/ram")
        || device.starts_with("/dev/zram")
    {
        return false;
    }
    if !mount_point.is_empty() && is_system_mount_point(mount_point) {
        return false;
    }
    if mount_point.starts_with("/media/") || mount_point.starts_with("/run/media/") {
        return true;
    }
    drive_removable
        || matches!(bus, "usb" | "sdio" | "mmc" | "ieee1394" | "firewire")
        || !hint_system
}

fn format_volume_size(size_bytes: u64, bump: &Bump) -> &str {
    const GIB: u64 = 1024 * 1024 * 1024;
    const MIB: u64 = 1024 * 1024;
    const KIB: u64 = 1024;
    if size_bytes >= GIB {
        let tenths = (size_bytes * 10) / GIB;
        CycleArena::alloc_fmt(bump, format_args!("{}.{} GB", tenths / 10, tenths % 10))
    } else if size_bytes >= MIB {
        CycleArena::alloc_fmt(bump, format_args!("{} MB", size_bytes / MIB))
    } else if size_bytes >= KIB {
        CycleArena::alloc_fmt(bump, format_args!("{} KB", size_bytes / KIB))
    } else {
        CycleArena::alloc_fmt(bump, format_args!("{size_bytes} B"))
    }
}

fn command_exists(bin: &str) -> bool {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            if dir.join(bin).is_file() {
                return true;
            }
        }
    }
    ["/usr/local/bin", "/usr/bin", "/bin"]
        .iter()
        .any(|dir| Path::new(dir).join(bin).is_file())
}

fn spawn_detached(bin: &str, args: &[&str]) {
    let resolved = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(bin)))
        .filter(|path| path.is_file());
    let mut cmd = match resolved {
        Some(path) => Command::new(path),
        None => Command::new(bin),
    };
    let _ = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn open_in_file_manager(mount_point: &str, prefer_pcmanfm: bool) {
    if mount_point.is_empty() {
        return;
    }
    if prefer_pcmanfm && command_exists("pcmanfm-qt") {
        spawn_detached("pcmanfm-qt", &[mount_point]);
        return;
    }
    let has_sibling_rxfm = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("rx-fm")))
        .is_some_and(|p| p.is_file());
    if has_sibling_rxfm || command_exists("rx-fm") {
        spawn_detached("rx-fm", &[mount_point]);
    } else if command_exists("pcmanfm-qt") {
        spawn_detached("pcmanfm-qt", &[mount_point]);
    }
}

fn poll_udisks2(
    conn: &Connection,
    state: &mut MountState,
    arena: &mut CycleArena,
) -> zbus::Result<()> {
    let manager = Proxy::new(
        conn,
        "org.freedesktop.UDisks2",
        "/org/freedesktop/UDisks2/Manager",
        "org.freedesktop.UDisks2.Manager",
    )?;
    let opts: HashMap<&str, Value<'_>> = HashMap::new();
    let paths: Vec<OwnedObjectPath> = manager.call("GetBlockDevices", &(&opts,))?;

    state.volumes.clear();
    arena.scope(|bump| {
        for obj_path in paths {
            let path_str = CycleArena::alloc_str(bump, obj_path.as_str());
            let Ok(block) = Proxy::new(
                conn,
                "org.freedesktop.UDisks2",
                path_str,
                "org.freedesktop.UDisks2.Block",
            ) else {
                continue;
            };

            let id_usage: String = block.get_property("IdUsage").unwrap_or_default();
            if id_usage != "filesystem" {
                continue;
            }
            let hint_ignore: bool = block.get_property("HintIgnore").unwrap_or(false);
            let hint_system: bool = block.get_property("HintSystem").unwrap_or(true);
            let dev_bytes: Vec<u8> = block.get_property("Device").unwrap_or_default();
            let device = decode_c_bytes::<48>(&dev_bytes);
            if device.is_empty() {
                continue;
            }

            let mut drive_removable = false;
            let mut bus = InlineStr::<24>::new();
            let mut drive_model = InlineStr::<64>::new();
            if let Ok(drive_path) = block.get_property::<OwnedObjectPath>("Drive") {
                if drive_path.as_str() != "/" {
                    let drive_ref = CycleArena::alloc_str(bump, drive_path.as_str());
                    if let Ok(drive) = Proxy::new(
                        conn,
                        "org.freedesktop.UDisks2",
                        drive_ref,
                        "org.freedesktop.UDisks2.Drive",
                    ) {
                        let rem: bool = drive.get_property("Removable").unwrap_or(false);
                        let mrem: bool = drive.get_property("MediaRemovable").unwrap_or(false);
                        let eject: bool = drive.get_property("Ejectable").unwrap_or(false);
                        drive_removable = rem || mrem || eject;
                        let bus_str: String =
                            drive.get_property("ConnectionBus").unwrap_or_default();
                        bus = InlineStr::from_str_truncate(&bus_str);
                        let model_str: String = drive.get_property("Model").unwrap_or_default();
                        drive_model = InlineStr::from_str_truncate(model_str.trim());
                    }
                }
            }

            let mut mount_point = InlineStr::<128>::new();
            if let Ok(fs) = Proxy::new(
                conn,
                "org.freedesktop.UDisks2",
                path_str,
                "org.freedesktop.UDisks2.Filesystem",
            ) {
                if let Ok(mps) = fs.get_property::<Vec<Vec<u8>>>("MountPoints") {
                    if let Some(first_mp) = mps.first() {
                        mount_point = decode_c_bytes::<128>(first_mp);
                    }
                }
            }

            if !should_include_volume(
                device.as_str(),
                id_usage.as_str(),
                hint_ignore,
                hint_system,
                drive_removable,
                bus.as_str(),
                mount_point.as_str(),
            ) {
                continue;
            }

            let raw_label: String = block.get_property("IdLabel").unwrap_or_default();
            let raw_fstype: String = block.get_property("IdType").unwrap_or_default();
            let size_bytes: u64 = block.get_property("Size").unwrap_or(0);
            let label = if !raw_label.trim().is_empty() {
                InlineStr::from_str_truncate(raw_label.trim())
            } else if !drive_model.is_empty() {
                drive_model
            } else {
                InlineStr::from_str_truncate(
                    device
                        .as_str()
                        .rsplit('/')
                        .next()
                        .unwrap_or(device.as_str()),
                )
            };

            let _ = state.volumes.insert(RemovableVolumeSlot {
                object_path: InlineStr::from_str_truncate(path_str),
                device,
                label,
                fstype: InlineStr::from_str_truncate(raw_fstype.trim()),
                mount_point,
                size_bytes,
                removable: drive_removable,
            });
        }
    });

    Ok(())
}

fn parse_udisksctl_mount_output(stdout: &str) -> Option<InlineStr<128>> {
    let idx = stdout.find(" at ")?;
    let tail = stdout[idx + 4..].trim().trim_end_matches('.');
    if tail.is_empty() {
        None
    } else {
        Some(InlineStr::from_str_truncate(tail))
    }
}

fn mount_volume(slot: &RemovableVolumeSlot) -> Result<InlineStr<128>, InlineStr<64>> {
    if slot.is_mounted() {
        return Ok(slot.mount_point);
    }
    if let Ok(conn) = Connection::system() {
        if let Ok(fs) = Proxy::new(
            &conn,
            "org.freedesktop.UDisks2",
            slot.object_path.as_str(),
            "org.freedesktop.UDisks2.Filesystem",
        ) {
            let opts: HashMap<&str, Value<'_>> = HashMap::new();
            if let Ok(mp) = fs.call::<_, _, String>("Mount", &(&opts,)) {
                if !mp.is_empty() {
                    return Ok(InlineStr::from_str_truncate(&mp));
                }
            }
        }
    }

    if let Ok(out) = Command::new("udisksctl")
        .args(["mount", "--no-user-interaction", "-b", slot.device.as_str()])
        .output()
    {
        if out.status.success() {
            let txt = String::from_utf8_lossy(&out.stdout);
            if let Some(mp) = parse_udisksctl_mount_output(&txt) {
                return Ok(mp);
            }
        }
    }
    Err(InlineStr::from_str_truncate("Error al montar dispositivo"))
}

fn unmount_volume(slot: &RemovableVolumeSlot) -> Result<(), InlineStr<64>> {
    if !slot.is_mounted() {
        return Ok(());
    }
    if let Ok(conn) = Connection::system() {
        if let Ok(fs) = Proxy::new(
            &conn,
            "org.freedesktop.UDisks2",
            slot.object_path.as_str(),
            "org.freedesktop.UDisks2.Filesystem",
        ) {
            let opts: HashMap<&str, Value<'_>> = HashMap::new();
            if fs.call::<_, _, ()>("Unmount", &(&opts,)).is_ok() {
                return Ok(());
            }
        }
    }

    if let Ok(st) = Command::new("udisksctl")
        .args([
            "unmount",
            "--no-user-interaction",
            "-b",
            slot.device.as_str(),
        ])
        .status()
    {
        if st.success() {
            return Ok(());
        }
    }
    Err(InlineStr::from_str_truncate(
        "Error al desmontar dispositivo",
    ))
}

#[derive(Debug)]
struct MountTray {
    state: MountState,
    title_cache: InlineStr<64>,
}

impl MountTray {
    fn new() -> Self {
        Self {
            state: MountState::new(),
            title_cache: InlineStr::from_str_truncate("USB: Sin dispositivos"),
        }
    }

    fn refresh_title(&mut self, arena: &mut CycleArena) {
        let state = &self.state;
        self.title_cache = arena.scope(|bump| InlineStr::from_str_truncate(state.summary_in(bump)));
    }
}

impl ksni::Tray for MountTray {
    fn id(&self) -> String {
        "rx-mount".into()
    }

    fn icon_name(&self) -> String {
        "drive-removable-media-usb-symbolic".into()
    }

    fn title(&self) -> String {
        self.title_cache.as_str().into()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = core_ui::applet_command("rx-mount")
            .arg("--popup")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let mut items: Vec<ksni::MenuItem<Self>> =
            Vec::with_capacity(self.state.volumes.len() * 2 + 4);
        items.push(
            StandardItem {
                label: self.title_cache.as_str().into(),
                enabled: false,
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);

        if self.state.volumes.is_empty() {
            items.push(
                StandardItem {
                    label: "Sin dispositivos extraibles".into(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
        } else {
            for (_, vol) in self.state.volumes.iter() {
                let vol_copy = *vol;
                if vol.is_mounted() {
                    items.push(
                        StandardItem {
                            label: format!(
                                "Abrir {} ({})",
                                vol.display_name(),
                                vol.mount_point.as_str()
                            ),
                            icon_name: "folder-open".into(),
                            activate: Box::new(move |_| {
                                open_in_file_manager(vol_copy.mount_point.as_str(), false);
                            }),
                            ..Default::default()
                        }
                        .into(),
                    );
                    items.push(
                        StandardItem {
                            label: format!("Desmontar {}", vol.display_name()),
                            icon_name: "media-eject".into(),
                            activate: Box::new(move |_| {
                                let _ = unmount_volume(&vol_copy);
                            }),
                            ..Default::default()
                        }
                        .into(),
                    );
                } else {
                    items.push(
                        StandardItem {
                            label: format!(
                                "Montar y abrir {} [{}]",
                                vol.display_name(),
                                vol.device.as_str()
                            ),
                            icon_name: "drive-removable-media-usb".into(),
                            activate: Box::new(move |_| {
                                if let Ok(mp) = mount_volume(&vol_copy) {
                                    open_in_file_manager(mp.as_str(), false);
                                }
                            }),
                            ..Default::default()
                        }
                        .into(),
                    );
                }
            }
        }

        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Gestor de dispositivos...".into(),
                icon_name: "drive-removable-media".into(),
                activate: Box::new(|_| {
                    let _ = core_ui::applet_command("rx-mount")
                        .arg("--popup")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Salir de rx-mount".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|_| std::process::exit(0)),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

struct MountPopupApp {
    state: MountState,
    selected: usize,
    scroll: usize,
    status: InlineStr<64>,
    live_system: bool,
    arena: CycleArena,
}

impl MountPopupApp {
    fn new(live_system: bool) -> Self {
        let mut state = MountState::new();
        let mut arena = CycleArena::new();
        if live_system {
            if let Ok(conn) = Connection::system() {
                let _ = poll_udisks2(&conn, &mut state, &mut arena);
            }
        }
        Self {
            state,
            selected: 0,
            scroll: 0,
            status: InlineStr::from_str_truncate("Clic para montar, desmontar o abrir"),
            live_system,
            arena,
        }
    }

    fn refresh(&mut self) {
        if self.live_system {
            if let Ok(conn) = Connection::system() {
                let mut latest = MountState::new();
                if poll_udisks2(&conn, &mut latest, &mut self.arena).is_ok() {
                    self.state = latest;
                    self.status = InlineStr::from_str_truncate("Lista actualizada");
                }
            }
        }
    }

    fn selected_slot(&self) -> Option<(core_arena::SlotId, RemovableVolumeSlot)> {
        self.state
            .volumes
            .iter()
            .nth(self.selected)
            .map(|(id, slot)| (id, *slot))
    }

    fn toggle_mount_selected(&mut self) {
        let Some((id, slot)) = self.selected_slot() else {
            return;
        };
        if !self.live_system {
            if let Some(entry) = self.state.volumes.get_mut(id) {
                if entry.is_mounted() {
                    entry.mount_point.clear();
                    self.status = InlineStr::from_str_truncate("Desmontado (sim)");
                } else {
                    entry.mount_point = InlineStr::from_str_truncate("/media/usb");
                    self.status = InlineStr::from_str_truncate("Montado en /media/usb (sim)");
                }
            }
            return;
        }

        if slot.is_mounted() {
            match unmount_volume(&slot) {
                Ok(()) => {
                    self.status = InlineStr::from_str_truncate("Dispositivo desmontado");
                    self.refresh();
                }
                Err(err) => self.status = err,
            }
        } else {
            match mount_volume(&slot) {
                Ok(_) => {
                    self.status = InlineStr::from_str_truncate("Dispositivo montado");
                    self.refresh();
                }
                Err(err) => self.status = err,
            }
        }
    }

    fn open_selected(&mut self, prefer_pcmanfm: bool) {
        let Some((_, slot)) = self.selected_slot() else {
            return;
        };
        if !self.live_system {
            self.status = if prefer_pcmanfm {
                InlineStr::from_str_truncate("Abriendo pcmanfm-qt (sim)")
            } else {
                InlineStr::from_str_truncate("Abriendo rx-fm (sim)")
            };
            return;
        }
        let target_mp = if slot.is_mounted() {
            Ok(slot.mount_point)
        } else {
            mount_volume(&slot)
        };
        match target_mp {
            Ok(mp) => {
                open_in_file_manager(mp.as_str(), prefer_pcmanfm);
                self.status = InlineStr::from_str_truncate("Abriendo carpeta");
                self.refresh();
            }
            Err(err) => self.status = err,
        }
    }
}

impl LayerAppHandler for MountPopupApp {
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

        let w = canvas.width() as f32;
        let h = canvas.height() as f32;
        canvas.clear_window(theme.bg_window);
        let root = UiRect::new(0.0, 0.0, w, h);
        RectWidget::bordered(root, theme.bg_window, theme.border).draw_surface(canvas, theme);

        let inner = root.inset(12.0);
        let (hdr, rest) = inner.split_top(26.0);
        let title_str = self.state.summary_in(bump);
        canvas.draw_text(
            text,
            title_str,
            hdr,
            theme.text_primary,
            theme.font_size + 1.0,
        );

        let (_, rest) = rest.split_top(6.0);
        let (list_r, rest) = rest.split_top((rest.h - 78.0).max(80.0));

        let mut items = ArenaVec::new_in(bump);
        if self.state.volumes.is_empty() {
            items.push(ListItem {
                primary: "No hay dispositivos extraibles detectados",
                secondary: Some("UDisks2"),
            });
        } else {
            for (_, vol) in self.state.volumes.iter() {
                let size_str = format_volume_size(vol.size_bytes, bump);
                let fs_tag = if vol.fstype.is_empty() {
                    "vol"
                } else {
                    vol.fstype.as_str()
                };
                let prim = CycleArena::alloc_fmt(
                    bump,
                    format_args!(
                        "{} ({}, {})",
                        vol.display_name(),
                        vol.device.as_str(),
                        fs_tag
                    ),
                );
                let sec = if vol.is_mounted() {
                    CycleArena::alloc_fmt(
                        bump,
                        format_args!("[Montado] {}", vol.mount_point.as_str()),
                    )
                } else {
                    CycleArena::alloc_fmt(bump, format_args!("[Desmontado] {size_str}"))
                };
                items.push(ListItem {
                    primary: prim,
                    secondary: Some(sec),
                });
            }
        }

        let list_res = ListWidget::new(list_r, &items).show(
            canvas,
            text,
            input,
            theme,
            &mut self.selected,
            &mut self.scroll,
        );
        if list_res.activated_index.is_some() && !self.state.volumes.is_empty() {
            self.open_selected(false);
        }

        let (_, footer) = rest.split_top(8.0);
        let gap = 6.0;
        let btn_h = 30.0;
        let has_sel = !self.state.volumes.is_empty();
        let selected_mounted = self
            .selected_slot()
            .is_some_and(|(_, slot)| slot.is_mounted());
        let mount_label = if selected_mounted {
            "Desmontar"
        } else {
            "Montar"
        };

        let col_w = ((inner.w - gap * 2.0) / 3.0).max(80.0);
        if (ButtonWidget {
            rect: UiRect::new(inner.x, footer.y, col_w, btn_h),
            label: mount_label,
            variant: ButtonVariant::Accent,
            focused: false,
            disabled: !has_sel,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.toggle_mount_selected();
        }
        if (ButtonWidget {
            rect: UiRect::new(inner.x + col_w + gap, footer.y, col_w, btn_h),
            label: "Abrir rx-fm",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !has_sel,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.open_selected(false);
        }
        if (ButtonWidget {
            rect: UiRect::new(inner.x + (col_w + gap) * 2.0, footer.y, col_w, btn_h),
            label: "pcmanfm-qt",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: !has_sel,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.open_selected(true);
        }

        let row2_y = footer.y + btn_h + 6.0;
        let ref_w = 90.0;
        let close_w = 78.0;
        let status_r = UiRect::new(
            inner.x,
            row2_y,
            (inner.w - ref_w - close_w - gap * 2.0).max(80.0),
            btn_h,
        );
        canvas.draw_text(
            text,
            self.status.as_str(),
            status_r.inset(4.0),
            theme.text_secondary,
            theme.font_size - 1.5,
        );
        if (ButtonWidget {
            rect: UiRect::new(
                inner.x + inner.w - ref_w - close_w - gap,
                row2_y,
                ref_w,
                btn_h,
            ),
            label: "Refrescar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
        {
            self.refresh();
        }
        !(ButtonWidget {
            rect: UiRect::new(inner.x + inner.w - close_w, row2_y, close_w, btn_h),
            label: "Cerrar",
            variant: ButtonVariant::Normal,
            focused: false,
            disabled: false,
        })
        .show(canvas, text, input, theme)
        .clicked
    }
}

fn spawn_udisks_signal_listener_on(
    sig_conn: Connection,
    wake_tx: mpsc::Sender<()>,
    dirty: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new()
        .name("udisks2-watch".into())
        .spawn(move || {
            let Ok(rule) = MatchRule::builder()
                .msg_type(MessageType::Signal)
                .sender("org.freedesktop.UDisks2")
                .map(|b| b.build())
            else {
                return;
            };
            let Ok(iter) = MessageIterator::for_match_rule(rule, &sig_conn, Some(64)) else {
                return;
            };
            for msg in iter {
                if msg.is_err() {
                    break;
                }
                dirty.store(true, Ordering::Release);
                if wake_tx.send(()).is_err() {
                    break;
                }
            }
        });
}

fn spawn_udisks_signal_listener(wake_tx: mpsc::Sender<()>, dirty: Arc<AtomicBool>) {
    if let Ok(sig_conn) = Connection::system() {
        spawn_udisks_signal_listener_on(sig_conn, wake_tx, dirty);
    }
}

pub struct MountDaemon {
    tray_handle: Option<ksni::blocking::Handle<MountTray>>,
    dirty: Arc<AtomicBool>,
    last_volumes: Vec<RemovableVolumeSlot>,
}

impl MountDaemon {
    pub fn init(sys_conn: &Connection, arena: &mut CycleArena, wake_tx: mpsc::Sender<()>) -> Self {
        let mut initial = MountTray::new();
        if let Err(err) = poll_udisks2(sys_conn, &mut initial.state, arena) {
            eprintln!("rx-mount: initial UDisks2 query warning: {err}");
        }
        initial.refresh_title(arena);
        let last_volumes: Vec<RemovableVolumeSlot> =
            initial.state.volumes.iter().map(|(_, v)| *v).collect();

        let tray_handle = match initial.assume_sni_available(true).spawn() {
            Ok(h) => Some(h),
            Err(err) => {
                eprintln!("rx-mount: failed to spawn SNI tray service: {err}");
                None
            }
        };

        let dirty = Arc::new(AtomicBool::new(false));
        spawn_udisks_signal_listener_on(sys_conn.clone(), wake_tx, Arc::clone(&dirty));
        Self {
            tray_handle,
            dirty,
            last_volumes,
        }
    }

    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn step(&mut self, sys_conn: &Connection, arena: &mut CycleArena) {
        let mut latest = MountState::new();
        if poll_udisks2(sys_conn, &mut latest, arena).is_ok() {
            let cur_volumes: Vec<RemovableVolumeSlot> =
                latest.volumes.iter().map(|(_, v)| *v).collect();
            if cur_volumes != self.last_volumes {
                self.last_volumes = cur_volumes;
                if let Some(ref handle) = self.tray_handle {
                    handle.update(|tray: &mut MountTray| {
                        tray.state = latest;
                        tray.refresh_title(arena);
                    });
                }
            }
        }
    }
}

fn sample_usb_slot() -> RemovableVolumeSlot {
    RemovableVolumeSlot {
        object_path: InlineStr::from_str_truncate("/org/freedesktop/UDisks2/block_devices/sdb1"),
        device: InlineStr::from_str_truncate("/dev/sdb1"),
        label: InlineStr::from_str_truncate("PENDRIVE_USB"),
        fstype: InlineStr::from_str_truncate("vfat"),
        mount_point: InlineStr::new(),
        size_bytes: 16 * 1024 * 1024 * 1024,
        removable: true,
    }
}

fn audit_100_frames_zero_growth() {
    let mut app = MountPopupApp::new(false);
    let _ = app.state.volumes.insert(sample_usb_slot());
    let mut arena = CycleArena::new();
    let mut canvas = SurfaceCanvas::new(460, 280).unwrap();
    let mut text = TextEngine::new();
    let input = InputState::new();
    let theme = Theme::lxqt_dark();

    assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    let baseline = arena.allocated_bytes();
    for _ in 0..100 {
        assert!(arena.scope(|bump| app.frame(&mut canvas, &mut text, &input, &theme, bump)));
    }
    assert_eq!(arena.allocated_bytes(), baseline);
}

fn run_self_test() {
    audit_100_frames_zero_growth();
    let mut tray = MountTray::new();
    let mut arena = CycleArena::new();
    let id = tray.state.volumes.insert(sample_usb_slot()).unwrap();
    tray.refresh_title(&mut arena);
    assert!(tray.title_cache.as_str().contains("PENDRIVE_USB"));
    tray.state.volumes.get_mut(id).unwrap().mount_point =
        InlineStr::from_str_truncate("/run/media/demo/PENDRIVE_USB");
    tray.refresh_title(&mut arena);
    assert!(tray.title_cache.as_str().contains("Montado"));
    println!("rx-mount self-test ok");
}

pub fn run_main() {
    let mut once = false;
    let mut popup = false;
    for arg in core_arena::applet_args() {
        match arg.as_str() {
            "--self-test" => {
                run_self_test();
                return;
            }
            "--once" | "--list" => once = true,
            "--popup" => popup = true,
            _ => {}
        }
    }

    if popup {
        let arena_cfg = ArenaConfig::load_or_default();
        let cfg = LayerSurfaceConfig {
            namespace: "rx-mount",
            layer: Layer::Overlay,
            anchor: Anchor::BOTTOM | Anchor::RIGHT,
            width: 460,
            height: 280,
            exclusive_zone: 0,
            keyboard_interactivity: KeyboardInteractivity::OnDemand,
            margin: (0, 8, arena_cfg.panel_height as i32 + 4, 0),
            tick_interval: std::time::Duration::from_millis(500),
        };
        if let Err(err) = run_layer_app(cfg, MountPopupApp::new(true)) {
            eprintln!("rx-mount: Wayland error: {err}");
            std::process::exit(1);
        }
        return;
    }

    let mut arena = CycleArena::new();
    let mut initial = MountTray::new();
    let conn = Connection::system().ok();
    if let Some(ref sys_conn) = conn {
        if let Err(err) = poll_udisks2(sys_conn, &mut initial.state, &mut arena) {
            eprintln!("rx-mount: initial UDisks2 query warning: {err}");
        }
    } else {
        eprintln!("rx-mount: system D-Bus unavailable, idling without crash");
    }
    initial.refresh_title(&mut arena);

    if once {
        println!("{}", initial.title_cache.as_str());
        for (_, vol) in initial.state.volumes.iter() {
            println!(
                "{} [{}] {} -> {}",
                vol.device.as_str(),
                vol.fstype.as_str(),
                vol.display_name(),
                if vol.is_mounted() {
                    vol.mount_point.as_str()
                } else {
                    "unmounted"
                }
            );
        }
        return;
    }

    let mut last_volumes: Vec<RemovableVolumeSlot> =
        initial.state.volumes.iter().map(|(_, v)| *v).collect();
    let handle = match initial.assume_sni_available(true).spawn() {
        Ok(h) => h,
        Err(err) => {
            eprintln!("rx-mount: failed to spawn SNI tray service: {err}");
            std::process::exit(1);
        }
    };

    let (wake_tx, wake_rx) = mpsc::channel();
    spawn_udisks_signal_listener(wake_tx, Arc::new(AtomicBool::new(false)));

    loop {
        match wake_rx.recv_timeout(POLL_FALLBACK_INTERVAL) {
            Ok(()) => {
                std::thread::sleep(Duration::from_millis(80));
                while wake_rx.try_recv().is_ok() {}
            }
            Err(mpsc::RecvTimeoutError::Timeout) | Err(mpsc::RecvTimeoutError::Disconnected) => {}
        }

        if let Ok(sys_conn) = Connection::system() {
            let mut latest = MountState::new();
            if poll_udisks2(&sys_conn, &mut latest, &mut arena).is_ok() {
                let cur_volumes: Vec<RemovableVolumeSlot> =
                    latest.volumes.iter().map(|(_, v)| *v).collect();
                if cur_volumes != last_volumes {
                    last_volumes = cur_volumes;
                    handle.update(|tray: &mut MountTray| {
                        tray.state = latest;
                        tray.refresh_title(&mut arena);
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_removable_usb_and_rejects_loop_or_system_root() {
        assert!(!should_include_volume(
            "/dev/loop0",
            "filesystem",
            false,
            false,
            false,
            "",
            "/snap/core"
        ));
        assert!(!should_include_volume(
            "/dev/sda1",
            "filesystem",
            false,
            true,
            false,
            "",
            "/"
        ));
        assert!(!should_include_volume(
            "/dev/sdb2",
            "crypto_LUKS",
            false,
            false,
            true,
            "usb",
            ""
        ));
        assert!(should_include_volume(
            "/dev/sdb1",
            "filesystem",
            false,
            false,
            true,
            "usb",
            ""
        ));
        assert!(should_include_volume(
            "/dev/sdc1",
            "filesystem",
            false,
            true,
            false,
            "usb",
            "/media/demo/BACKUP"
        ));
        assert_eq!(
            parse_udisksctl_mount_output("Mounted /dev/sdb1 at /media/demo/USB."),
            Some(InlineStr::from_str_truncate("/media/demo/USB"))
        );
    }

    #[test]
    fn simulated_mount_unmount_toggles_slot_in_fixed_slot_arena() {
        let mut app = MountPopupApp::new(false);
        let id = app.state.volumes.insert(sample_usb_slot()).unwrap();
        assert!(!app.state.volumes.get(id).unwrap().is_mounted());

        app.toggle_mount_selected();
        assert!(app.state.volumes.get(id).unwrap().is_mounted());
        assert_eq!(
            app.state.volumes.get(id).unwrap().mount_point.as_str(),
            "/media/usb"
        );

        app.toggle_mount_selected();
        assert!(!app.state.volumes.get(id).unwrap().is_mounted());
    }

    #[test]
    fn zero_arena_growth_over_100_frames_after_warmup() {
        audit_100_frames_zero_growth();
    }
}
