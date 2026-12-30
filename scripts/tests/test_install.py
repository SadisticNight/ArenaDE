#!/usr/bin/env python3
"""Exercise the installer in a temporary home, with APT/build/system writes mocked."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class InstallTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="arenade-install-test-")
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        self.repo = self.base / "repo"
        self.home = self.base / "home"
        self.mock = self.base / "commands"
        self.mock.mkdir()
        self.home.mkdir()
        self.env = dict(os.environ, HOME=str(self.home),
                        XDG_CONFIG_HOME=str(self.home / ".config"),
                        XDG_DATA_HOME=str(self.home / ".local/share"),
                        XDG_STATE_HOME=str(self.home / ".local/state"),
                        XDG_CURRENT_DESKTOP="",
                        PATH=f"{self.mock}:/usr/bin:/bin",
                        MOCK_ROOT=str(self.base / "system"),
                        MOCK_LOG=str(self.base / "calls"),
                        MOCK_REPO=str(self.repo))
        for name in ("install.sh", "install-deps.sh", "install-virtualbox-launcher.py"):
            target = self.repo / "scripts" / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / "scripts" / name, target)
        self.write("scripts/build-labwc-runtime.sh", '#!/bin/sh\necho "private runtime prepared $*" >> "$MOCK_LOG"\n', executable=True)
        self.write("scripts/install-runtime-deps.sh", '#!/bin/sh\necho "runtime deps mocked" >> "$MOCK_LOG"\n', executable=True)
        self.write("dist/gtk/arena/install.py", "# Theme copy is independent of installer control flow.\n")
        self.write("assets/icons/fluent-menu/menu.svg", "<svg/>\n")
        self.write("assets/icons/fluent-menu/LICENSE", "fixture\n")
        self.write("assets/icons/lock-avatars/256x256/arenade.png", "fixture\n")
        for theme in ("ArenaDE-Cobre", "ArenaDE-Cobre-Panel"):
            self.write(f"assets/icons/{theme}/index.theme", "[Icon Theme]\nName=Fixture\n")
        for size in ("scalable", "32x32"):
            for name in ("rx-calc", "rx-settings", "rx-tasks", "arenade-cobre-recortes",
                         "kali-nmap", "kali-zenmap-root", "chatgpt", "antigravity"):
                self.write(f"assets/icons/ArenaDE-Cobre/{size}/apps/{name}.png", "fixture\n")
        for sound in range(1, 5):
            self.write(f"SONIDO-STARTUP/Retro_1990s_{sound}.wav", "fixture\n")
        for name in ("rx-calc.desktop", "rx-install.desktop", "arenade-limit-ui.desktop"):
            self.write("dist/" + name, "[Desktop Entry]\nName=Fixture\n")
        for name in ("arenade-limit", "target", "arenade-limit-ui", "arenade-refresh-display",
                     "arenade-start"):
            self.write("dist/" + name, "#!/bin/sh\nexit 0\n", executable=True)
        self.write("dist/terminal.conf", "fixture\n")
        for face in ("Regular", "Bold", "Italic", "BoldItalic"):
            self.write(f"assets/fonts/Hack/HackNerdFont-{face}.ttf", f"font-{face}\n")
        self.write("assets/fonts/Hack/LICENSE.md", "font license\n")
        self.stub = self.write("fixture-binary", '''#!/bin/sh
printf '%s %s\n' "$(basename "$0")" "$*" >> "$MOCK_LOG"
if [ "$(basename "$0")" = rx-clip ] && [ "$1" = --self-test ] && [ "${MOCK_CLIP_SELF_TEST_FAILURE:-0}" = 1 ]; then
    echo 'fixture: rx-clip self-test failed' >&2
    exit 1
fi
if [ "$(basename "$0")" = rx-config ] && [ "${MOCK_THEME_FAILURE:-0}" = 1 ]; then
    echo 'fixture: theme sync failed' >&2
    exit 1
fi
''', executable=True)
        self.write_binary()
        self.command("id", '#!/bin/sh\ncase "$1" in -u) echo "${MOCK_UID:-1000}";; -un) echo fixture;; esac\n')
        self.command("sudo", r'''#!/usr/bin/python3
import os, pathlib, sys
args = sys.argv[1:]
if args[0] == 'install' and '-o' in args:
    pos = args.index('-o'); del args[pos:pos+2]
args = [os.environ['MOCK_ROOT'] + x if x.startswith(('/usr/', '/etc/')) else x for x in args]
with open(os.environ['MOCK_LOG'], 'a') as log: log.write('sudo ' + ' '.join(args) + '\n')
os.execvp(args[0], args)
''')
        self.command("systemctl", r'''#!/usr/bin/python3
import os, pathlib, sys
args = sys.argv[1:]
with open(os.environ['MOCK_LOG'], 'a') as log:
    log.write('systemctl ' + ' '.join(args) + '\n')
if args[0] == os.environ.get('MOCK_SYSTEMCTL_FAILURE'):
    sys.exit(1)
if args[0] == 'add-requires':
    assert args == ['add-requires', 'local-fs.target', 'systemd-remount-fs.service']
    link = pathlib.Path(os.environ['MOCK_ROOT']) / 'etc/systemd/system/local-fs.target.requires/systemd-remount-fs.service'
    link.parent.mkdir(parents=True, exist_ok=True)
    if not link.is_symlink():
        link.symlink_to('/usr/lib/systemd/system/systemd-remount-fs.service')
elif args[0] == 'start':
    assert args == ['start', 'systemd-remount-fs.service']
elif args[0] == 'is-active':
    assert args == ['is-active', '--quiet', 'systemd-remount-fs.service']
else:
    assert args == ['daemon-reload']
''')
        self.command("findmnt", '#!/bin/sh\nprintf "%s\\n" "${MOCK_ROOT_OPTIONS:-rw,relatime}"\n')
        self.command("systemd-run", r'''#!/usr/bin/python3
import os, subprocess, sys
args = sys.argv[1:]
assert '--user' in args and '--scope' in args
assert 'CPUQuota=50%' in args and 'CPUWeight=1' in args
with open(os.environ['MOCK_LOG'], 'a') as log: log.write('limited ' + ' '.join(args) + '\n')
sys.exit(subprocess.run(args[args.index('nice'):]).returncode)
''')
        self.command("cargo", r'''#!/usr/bin/python3
import os, pathlib, shutil
assert os.environ['CARGO_BUILD_JOBS'] == '1'
with open(os.environ['MOCK_LOG'], 'a') as log: log.write('cargo build mocked\n')
root = pathlib.Path(os.environ['MOCK_REPO'])
(root / 'target/release').mkdir(parents=True, exist_ok=True)
shutil.copy2(root / 'fixture-binary', root / 'target/release/arenade')
''')
        self.command("cc", '#!/bin/sh\ncat >/dev/null\nexit 0\n')
        self.command("pkg-config", '#!/bin/sh\nexit "${MOCK_PKG_FAILURE:-0}"\n')
        self.command("apt-get", '#!/bin/sh\nprintf "apt %s\\n" "$*" >> "$MOCK_LOG"\n')
        self.command("pkill", '#!/bin/sh\nprintf "pkill %s\\n" "$*" >> "$MOCK_LOG"\nexit "${MOCK_PKILL_STATUS:-1}"\n')
        for name in ("rustc", "xdg-mime", "update-desktop-database", "kbuildsycoca6",
                     "kwriteconfig6", "gtk-update-icon-cache"):
            self.command(name, "#!/bin/sh\nexit 0\n")

    def write(self, name, text, executable=False):
        target = self.repo / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)
        if executable:
            target.chmod(0o755)
        return target

    def command(self, name, text):
        target = self.mock / name
        target.write_text(text)
        target.chmod(0o755)

    def write_binary(self):
        target = self.repo / "target/release/arenade"
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(self.stub, target)

    def run_install(self, *args, success=True):
        result = subprocess.run([str(self.repo / "scripts/install.sh"), *args],
                                env=self.env, capture_output=True, text=True)
        if success:
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        return result.stdout + result.stderr

    def test_user_only_updates_wm_and_backs_up_configuration(self):
        config = self.home / ".config/arenade/config.toml"
        config.parent.mkdir(parents=True)
        original = '[session]\nwindow_manager = "kwin_wayland"\nbrowser = "custom"\n'
        config.write_text(original)
        output = self.run_install("--no-build", "--user-only", "--wm=labwc")
        self.assertIn('window_manager = "labwc"', config.read_text())
        self.assertIn('browser = "custom"', config.read_text())
        backups = list((self.home / ".local/state/arenade/install-backups").glob("*/arenade/config.toml"))
        self.assertEqual([p.read_text() for p in backups], [original])
        self.assertIn("No se registró", output)
        self.assertFalse((self.base / "system/usr/local/bin/arenade-session").exists())
        self.assertTrue((self.home / ".local/bin/rx-panel").is_file())

    def test_system_runtime_choice_skips_private_builder_and_persists(self):
        self.run_install("--no-build", "--user-only", "--runtime=system")
        calls = (self.base / 'calls').read_text()
        self.assertNotIn('private runtime prepared', calls)
        self.assertEqual((self.home / '.local/share/arenade/runtime/mode').read_text(), 'system\n')

    def test_new_private_install_ignores_old_host_labwc_for_compositor_selection(self):
        self.command('labwc', '#!/bin/sh\necho "labwc 0.9.3"\n')
        self.command('kwin_wayland', '#!/bin/sh\nexit 0\n')
        self.run_install('--no-build', '--user-only')
        config = (self.home / '.config/arenade/config.toml').read_text()
        self.assertIn('window_manager = "labwc"', config)

    def test_runtime_archive_is_forwarded_without_building_host_dependencies(self):
        self.run_install("--no-build", "--user-only", "--runtime-archive=/tmp/runtime with spaces.tar.gz")
        calls = (self.base / 'calls').read_text()
        self.assertIn('private runtime prepared --import-archive /tmp/runtime with spaces.tar.gz --prepare-only', calls)
        self.assertNotIn('runtime deps mocked', calls)

    def test_failed_staged_shell_does_not_select_prepared_compositor(self):
        self.env['MOCK_CLIP_SELF_TEST_FAILURE'] = '1'
        self.run_install("--no-build", "--user-only", success=False)
        calls = (self.base / 'calls').read_text().splitlines()
        self.assertEqual([line for line in calls if line.startswith('private runtime prepared')],
                         ['private runtime prepared --prepare-only'])
        self.assertFalse((self.home / '.local/share/arenade/runtime/mode').exists())

    def test_full_install_registers_login_without_forcing_compositor(self):
        self.run_install("--no-build", "--wm=labwc")
        wrapper = self.base / "system/usr/local/bin/arenade-session"
        self.assertIn('exec "$HOME/.local/bin/arenade-start"', wrapper.read_text())
        self.assertNotIn("export ARENADE_WM=", wrapper.read_text())
        desktop = self.base / "system/usr/share/wayland-sessions/arenade.desktop"
        self.assertIn("Exec=/usr/local/bin/arenade-session", desktop.read_text())

    def test_system_install_persists_remount_dependency_on_repeated_installs(self):
        for _ in range(2):
            self.run_install("--no-build", "--runtime=system")
        link = self.base / "system/etc/systemd/system/local-fs.target.requires/systemd-remount-fs.service"
        self.assertEqual(os.readlink(link), '/usr/lib/systemd/system/systemd-remount-fs.service')
        calls = (self.base / "calls").read_text().splitlines()
        commands = [line for line in calls if line.startswith('systemctl ')]
        expected = ['systemctl start systemd-remount-fs.service',
                    'systemctl add-requires local-fs.target systemd-remount-fs.service',
                    'systemctl daemon-reload',
                    'systemctl is-active --quiet systemd-remount-fs.service']
        self.assertEqual(commands, expected * 2)

    def test_user_only_does_not_modify_system_remount_configuration(self):
        self.run_install("--no-build", "--user-only", "--runtime=system")
        self.assertNotIn('systemctl ', (self.base / "calls").read_text())
        self.assertFalse((self.base / 'system').exists())

    def test_failed_remount_setup_stops_before_replacing_installed_binary(self):
        for operation in ('start', 'add-requires', 'daemon-reload', 'is-active'):
            with self.subTest(operation=operation):
                self.env['MOCK_SYSTEMCTL_FAILURE'] = operation
                self.run_install("--no-build", "--runtime=system", success=False)
                self.assertFalse((self.home / '.local/bin/arenade').exists())

    def test_read_only_root_stops_system_install_after_remount_attempt(self):
        self.env['MOCK_ROOT_OPTIONS'] = 'ro,relatime'
        output = self.run_install("--no-build", "--runtime=system", success=False)
        self.assertIn('/ sigue en solo lectura', output)
        calls = (self.base / 'calls').read_text()
        self.assertIn('systemctl start systemd-remount-fs.service', calls)
        self.assertNotIn('systemctl add-requires', calls)
        self.assertFalse((self.home / '.local/bin/arenade').exists())

    def test_build_and_dependencies_are_mocked_and_resource_limited(self):
        self.run_install("--install-deps", "--user-only", "--wm=labwc")
        calls = (self.base / "calls").read_text()
        self.assertIn("libxkbcommon-dev", calls)
        self.assertIn("qt5ct qt6ct", calls)
        self.assertIn("apt update", calls)
        self.assertIn("--release --locked", calls)
        self.assertIn("CPUQuota=50%", calls)
        self.assertIn("cargo build mocked", calls)
        self.assertNotIn("kwin-wayland breeze", calls)

    def test_dependencies_match_selected_compositor(self):
        script = str(self.repo / "scripts/install-deps.sh")
        for choice, expected, unwanted in (
                ("auto", "labwc xdg-desktop-portal-wlr slurp kwin-wayland breeze xdg-desktop-portal-kde", None),
                ("kwin_wayland", "kwin-wayland breeze", " labwc")):
            (self.base / "calls").unlink(missing_ok=True)
            result = subprocess.run([script, choice], env=self.env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            calls = (self.base / "calls").read_text()
            self.assertIn(expected, calls)
            if unwanted:
                self.assertNotIn(unwanted, calls)

    def test_update_preserves_existing_compositor_without_wm_option(self):
        config = self.home / ".config/arenade/config.toml"
        config.parent.mkdir(parents=True)
        config.write_text('[session]\nwindow_manager = "labwc"\n')
        self.run_install("--no-build", "--user-only")
        self.assertEqual(config.read_text(), '[session]\nwindow_manager = "labwc"\n')

    def test_virtualbox_launcher_uses_private_dbus_xcb_and_is_idempotent(self):
        applications = self.home / ".local/share/applications"
        applications.mkdir(parents=True)
        launcher = applications / "virtualbox.desktop"
        original = ('[Desktop Entry]\nName=VirtualBox\n'
                    'Exec=env QT_QPA_PLATFORM=wayland VirtualBox %U\n'
                    'Icon=virtualbox\n[Desktop Action Manager]\nExec=VirtualBox --manager\n')
        launcher.write_text(original)
        self.run_install("--no-build", "--user-only")
        updated = launcher.read_text()
        self.assertIn("Exec=dbus-run-session -- env QT_QPA_PLATFORM=xcb VirtualBox %U", updated)
        self.assertIn("Exec=dbus-run-session -- env QT_QPA_PLATFORM=xcb VirtualBox --manager", updated)
        self.assertNotIn("QT_QPA_PLATFORM=wayland", updated)
        backups = list((self.home / ".local/state/arenade/install-backups").glob("*/applications/virtualbox.desktop"))
        self.assertIn(original, [path.read_text() for path in backups])
        self.run_install("--no-build", "--user-only")
        self.assertEqual(launcher.read_text(), updated)

    def test_virtualbox_system_launcher_preserves_arguments_and_other_apps(self):
        system = self.base / "xdg/applications"
        system.mkdir(parents=True)
        self.env["XDG_DATA_DIRS"] = str(system.parent)
        original = ('[Desktop Entry]\nName=VirtualBox\n'
                    'Exec=VirtualBox --startvm "Test VM" %U\n')
        (system / "org.virtualbox.VirtualBox.desktop").write_text(original)
        for name in ("vmware", "proxmox"):
            (system / f"{name}.desktop").write_text(
                f"[Desktop Entry]\nName={name}\nExec={name} %U\n")
        self.run_install("--no-build", "--user-only")
        applications = self.home / ".local/share/applications"
        self.assertIn(
            'Exec=dbus-run-session -- env QT_QPA_PLATFORM=xcb VirtualBox --startvm "Test VM" %U',
            (applications / "org.virtualbox.VirtualBox.desktop").read_text())
        self.assertEqual((system / "org.virtualbox.VirtualBox.desktop").read_text(), original)
        for name in ("vmware", "proxmox"):
            self.assertFalse((applications / f"{name}.desktop").exists())

    def test_theme_failure_is_reported_and_stops_registration(self):
        self.env["MOCK_THEME_FAILURE"] = "1"
        output = self.run_install("--no-build", success=False)
        self.assertIn("fixture: theme sync failed", output)
        self.assertIn("no se pudo aplicar el tema", output)
        self.assertFalse((self.base / "system/usr/local/bin/arenade-session").exists())

    def test_missing_binary_never_builds_with_no_build(self):
        (self.repo / "target/release/arenade").unlink()
        output = self.run_install("--no-build", success=False)
        self.assertIn("--no-build requiere", output)
        self.assertFalse((self.base / "calls").exists())

    def test_invalid_arguments_and_root_are_rejected(self):
        self.run_install("--wm=invalid", success=False)
        self.run_install("--unknown", success=False)
        self.env["MOCK_UID"] = "0"
        self.assertIn("sin sudo", self.run_install("--no-build", success=False))

    def test_user_desktop_variants_use_themed_icons_and_are_backed_up(self):
        applications = self.home / ".local/share/applications"
        applications.mkdir(parents=True)
        variants = {
            "ChatGPT.desktop": ("ChatGPT", "chatgpt --profile=main", "chatgpt"),
            "com.openai.chatgpt.desktop": ("ChatGPT Flatpak", "/usr/bin/chatgpt", "chatgpt"),
            "antigravity-app.desktop": ("Antigravity", "/opt/antigravity/bin/antigravity %U", "antigravity"),
            "com.google.antigravity.desktop": ("Antigravity DNS", "/usr/bin/antigravity", "antigravity"),
        }
        originals = {}
        for filename, (app_name, exec_cmd, _) in variants.items():
            content = (
                f"[Desktop Entry]\nName={app_name}\nExec={exec_cmd}\n"
                f"Icon=/opt/vendor/old-{filename}.png\n"
            )
            originals[filename] = content
            (applications / filename).write_text(content)

        self.run_install("--no-build", "--user-only")
        first_run = {}
        for filename, (_, exec_cmd, canonical) in variants.items():
            updated = (applications / filename).read_text()
            first_run[filename] = updated
            self.assertIn(f"Exec={exec_cmd}", updated)
            self.assertIn(f"Icon={canonical}", updated)
            if canonical == "chatgpt":
                self.assertIn("StartupWMClass=Chatgpt\n", updated)
            self.assertNotIn("/opt/vendor/old-", updated)
            backups = list((self.home / ".local/state/arenade/install-backups").glob(f"*/applications/{filename}"))
            self.assertIn(originals[filename], [p.read_text() for p in backups])

        self.run_install("--no-build", "--user-only")
        for filename, expected in first_run.items():
            self.assertEqual((applications / filename).read_text(), expected)

    def test_system_desktop_variants_copy_to_user_with_themed_icons(self):
        system = self.base / "xdg/applications"
        system.mkdir(parents=True)
        self.env["XDG_DATA_DIRS"] = str(system.parent)
        system_variants = {
            "com.google.antigravity.desktop": ("Antigravity", "/usr/bin/antigravity %U", "antigravity"),
            "openai-codex-electron.desktop": ("ChatGPT", "/opt/openai/codex %U", "chatgpt"),
        }
        originals = {}
        for filename, (app_name, exec_cmd, _) in system_variants.items():
            content = f"[Desktop Entry]\nName={app_name}\nExec={exec_cmd}\nIcon=vendor-icon\n"
            originals[filename] = content
            (system / filename).write_text(content)
        unrelated = "[Desktop Entry]\nName=OtherApp\nExec=/usr/bin/other\nIcon=other\n"
        (system / "other-unrelated.desktop").write_text(unrelated)

        self.run_install("--no-build", "--user-only")
        applications = self.home / ".local/share/applications"
        for filename, (_, exec_cmd, canonical) in system_variants.items():
            user_copy = (applications / filename).read_text()
            self.assertIn(f"Exec={exec_cmd}", user_copy)
            self.assertIn(f"Icon={canonical}", user_copy)
            if canonical == "chatgpt":
                self.assertIn("StartupWMClass=Chatgpt\n", user_copy)
            self.assertEqual((system / filename).read_text(), originals[filename])
        self.assertFalse((applications / "other-unrelated.desktop").exists())

    def test_rx_clip_symlink_self_test_and_virtualbox_launcher_are_applied(self):
        applications = self.home / ".local/share/applications"
        applications.mkdir(parents=True)
        launcher = applications / "virtualbox.desktop"
        launcher.write_text("[Desktop Entry]\nName=VirtualBox\nExec=VirtualBox %U\n")

        self.run_install("--no-build", "--user-only")

        bin_dir = self.home / ".local/bin"
        arenade_bin = bin_dir / "arenade"
        rx_clip = bin_dir / "rx-clip"
        self.assertTrue(rx_clip.is_symlink())
        self.assertEqual(os.readlink(rx_clip), "arenade")
        self.assertEqual((bin_dir / "rx-panel").stat().st_ino, arenade_bin.stat().st_ino)
        self.assertEqual((bin_dir / "rx-shot").stat().st_ino, arenade_bin.stat().st_ino)

        calls = (self.base / "calls").read_text()
        self.assertIn("rx-clip --self-test", calls)
        self.assertNotIn("pkill ", calls)
        self.assertIn(
            "Exec=dbus-run-session -- env QT_QPA_PLATFORM=xcb VirtualBox %U",
            launcher.read_text(),
        )

    def test_invalid_binary_preserves_existing_installation_and_configuration(self):
        binary = self.repo / "target/release/arenade"
        binary.write_bytes(bytes(128))
        binary.chmod(0o755)
        installed = self.home / ".local/bin/arenade"
        installed.parent.mkdir(parents=True)
        installed.write_text("existing installation\n")
        config = self.home / ".config/arenade/config.toml"
        config.parent.mkdir(parents=True)
        config.write_text("# existing configuration\n")

        output = self.run_install("--no-build", "--user-only", success=False)

        self.assertIn("no se reemplazó la instalación existente", output)
        self.assertEqual(installed.read_text(), "existing installation\n")
        self.assertEqual(config.read_text(), "# existing configuration\n")
        self.assertFalse(list(installed.parent.glob(".arenade-install.*")))
        self.assertFalse((self.home / ".local/state/arenade/install-backups").exists())

    def test_rx_clip_self_test_failure_aborts_install_and_skips_reload(self):
        self.env["MOCK_CLIP_SELF_TEST_FAILURE"] = "1"
        self.env["XDG_CURRENT_DESKTOP"] = "ArenaDE"
        self.env["MOCK_PKILL_STATUS"] = "0"

        output = self.run_install("--no-build", success=False)

        self.assertIn("autocomprobación de rx-clip", output)
        self.assertFalse((self.base / "system/usr/local/bin/arenade-session").exists())
        calls = (self.base / "calls").read_text()
        self.assertIn("rx-clip --self-test", calls)
        self.assertNotIn("pkill ", calls)

    def test_active_arenade_session_reloads_only_rx_clip(self):
        self.env["XDG_CURRENT_DESKTOP"] = "ArenaDE"
        self.env["MOCK_PKILL_STATUS"] = "0"

        output = self.run_install("--no-build", "--user-only")

        self.assertIn("rx-clip reiniciado (SIGTERM)", output)
        calls = (self.base / "calls").read_text()
        self.assertIn("pkill -TERM -u 1000 -x rx-clip", calls)

        (self.base / "calls").unlink()
        self.env["MOCK_PKILL_STATUS"] = "1"
        output_idle = self.run_install("--no-build", "--user-only")
        self.assertNotIn("rx-clip reiniciado (SIGTERM)", output_idle)
        calls_idle = (self.base / "calls").read_text()
        self.assertIn("pkill -TERM -u 1000 -x rx-clip", calls_idle)

    def test_config_migration_and_repair_never_exclude_rx_clip(self):
        config = self.home / ".config/arenade/config.toml"
        config.parent.mkdir(parents=True)
        config.write_text(
            '[session]\nwindow_manager = "labwc"\nsession_modules = "rx-bg,rx-panel,rx-notify"\n'
        )

        self.run_install("--no-build", "--user-only", "--repair-appearance")

        updated = config.read_text()
        self.assertIn('session_modules = "rx-bg,rx-panel,rx-notify,rx-clip"', updated)

    def test_bundled_nerd_fonts_installed_without_apt_and_repaired(self):
        # Ubuntu's fonts-hack package is not the patched Nerd Font family.
        self.run_install("--no-build", "--user-only")
        font_dir = self.home / ".local/share/fonts/NerdFonts"
        for face in ("Regular", "Bold", "Italic", "BoldItalic"):
            font = font_dir / f"HackNerdFont-{face}.ttf"
            self.assertEqual(font.read_text(), f"font-{face}\n")
            font.write_text("broken")
        self.assertEqual((font_dir / "Hack-LICENSE.md").read_text(), "font license\n")
        self.run_install("--no-build", "--user-only")
        for face in ("Regular", "Bold", "Italic", "BoldItalic"):
            self.assertEqual((font_dir / f"HackNerdFont-{face}.ttf").read_text(),
                             f"font-{face}\n")
        self.assertNotIn("apt-get", (self.base / "calls").read_text())


if __name__ == "__main__":
    unittest.main()
