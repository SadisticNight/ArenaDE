#!/usr/bin/env python3
"""Exercise runtime selection without touching the host bus, libraries or desktop."""
import os
import importlib.util
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import tarfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location('runtime_builder', ROOT / 'scripts/build-labwc-runtime.py')
BUILDER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(BUILDER)


class RuntimeImportTests(unittest.TestCase):
    def artifact(self, directory, **overrides):
        tree = directory / 'runtime'
        (tree / 'bin').mkdir(parents=True)
        binary = b'not-an-executable; must never be run during a rejected import'
        (tree / 'bin/labwc').write_bytes(binary)
        manifest = dict(architecture=BUILDER.platform.machine(), identity_bridge='revision',
                        os_release=Path('/etc/os-release').read_text(),
                        binary_sha256=hashlib.sha256(binary).hexdigest())
        manifest.update(overrides)
        (tree / 'manifest.json').write_text(json.dumps(manifest))
        archive = directory / 'runtime.tar.gz'
        with tarfile.open(archive, 'w:gz') as tar:
            tar.add(tree, arcname='runtime')
        return archive

    def test_foreign_distribution_is_rejected_before_executing_binary(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            archive = self.artifact(directory, os_release='ID=other\nVERSION_ID=1\n')
            final = directory / 'installation/version'
            with self.assertRaisesRegex(RuntimeError, 'distribución'):
                BUILDER.import_runtime(archive, final, 'revision')
            self.assertFalse(final.exists())

    def test_corrupted_binary_is_rejected_before_activation(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            archive = self.artifact(directory, binary_sha256='0' * 64)
            final = directory / 'installation/version'
            with self.assertRaisesRegex(RuntimeError, 'manifiesto'):
                BUILDER.import_runtime(archive, final, 'revision')
            self.assertFalse(final.exists())


class RuntimeSelectionTests(unittest.TestCase):
    def launch(self, mode, private=True):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            commands = home / 'commands'
            commands.mkdir()
            log = home / 'selected'
            runtime = home / '.local/share/arenade/runtime'
            runtime.mkdir(parents=True)
            if mode:
                (runtime / 'mode').write_text(mode + '\n')
            binary = '''#!/bin/sh
if [ "$1" = --version ]; then echo 'labwc 0.20.3 (+xwayland) wlroots-0.20.2'; exit; fi
printf '%s\\n' '%s' "$*" "${LD_LIBRARY_PATH-unset}" > "$SELECTION_LOG"
'''
            system = commands / 'labwc'
            system.write_text(binary % ('%s', 'system'))
            system.chmod(0o755)
            if private:
                compositor = runtime / 'current/bin/labwc'
                compositor.parent.mkdir(parents=True)
                compositor.write_text(binary % ('%s', 'private'))
                compositor.chmod(0o755)
            session = home / '.local/bin/rx-session'
            session.parent.mkdir(parents=True)
            session.write_text('#!/bin/sh\nexit 0\n')
            session.chmod(0o755)
            for name in ['dbus-send', 'dbus-update-activation-environment', 'systemctl']:
                command = commands / name
                command.write_text('#!/bin/sh\nexit 0\n')
                command.chmod(0o755)
            env = dict(os.environ, HOME=str(home), PATH=f'{commands}:/usr/bin:/bin',
                       XDG_DATA_HOME=str(home / '.local/share'),
                       XDG_CONFIG_HOME=str(home / '.config'),
                       XDG_STATE_HOME=str(home / '.local/state'), WAYLAND_DISPLAY='',
                       ARENADE_SMOKE_LOG='test', ARENADE_WM='labwc',
                       DBUS_SESSION_BUS_ADDRESS='mock', SELECTION_LOG=str(log))
            env.pop('ARENADE_LABWC_RUNTIME', None)
            env.pop('LD_LIBRARY_PATH', None)
            result = subprocess.run(['sh', str(ROOT / 'dist/arenade-start')], env=env,
                                    capture_output=True, text=True, timeout=10)
            return result, log.read_text() if log.exists() else ''

    def test_private_compositor_does_not_shadow_or_replace_system(self):
        result, selected = self.launch('private')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(selected.startswith('private\n-S '), selected)
        self.assertTrue(selected.endswith('unset\n'), selected)

    def test_system_escape_hatch_is_persistent(self):
        result, selected = self.launch('system')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(selected.startswith('system\n-S '), selected)

    def test_missing_required_runtime_does_not_start_another_compositor(self):
        result, selected = self.launch('private', private=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('falta el runtime privado', result.stderr)
        self.assertEqual(selected, '')

    def test_auto_prefers_private_compositor(self):
        result, selected = self.launch('')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(selected.startswith('private\n'), selected)


if __name__ == '__main__':
    unittest.main()
