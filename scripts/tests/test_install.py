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
                        PATH=f"{self.mock}:/usr/bin:/bin",
                        MOCK_ROOT=str(self.base / "system"),
                        MOCK_LOG=str(self.base / "calls"),
                        MOCK_REPO=str(self.repo))
        for name in ("install.sh", "install-deps.sh", "install-virtualbox-launcher.py"):
            target = self.repo / "scripts" / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / "scripts" / name, target)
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
        self.stub = self.write("fixture-binary", '''#!/bin/sh
printf '%s %s\n' "$(basename "$0")" "$*" >> "$MOCK_LOG"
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

    def test_full_install_registers_login_without_forcing_compositor(self):
        self.run_install("--no-build", "--wm=labwc")
        wrapper = self.base / "system/usr/local/bin/arenade-session"
        self.assertIn('exec "$HOME/.local/bin/arenade-start"', wrapper.read_text())
        self.assertNotIn("export ARENADE_WM=", wrapper.read_text())
        desktop = self.base / "system/usr/share/wayland-sessions/arenade.desktop"
        self.assertIn("Exec=/usr/local/bin/arenade-session", desktop.read_text())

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
                ("auto", "labwc kwin-wayland breeze", None),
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


if __name__ == "__main__":
    unittest.main()
