#!/usr/bin/env python3
"""Build a pinned, isolated compositor; never install libraries into the host."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request

import importlib.util

ROOT = Path(__file__).resolve().parents[1]
SOURCES = {
    'labwc': ('0.20.3', 'https://codeload.github.com/labwc/labwc/tar.gz/refs/tags/0.20.3',
              '1e70a5b74f149c5b47da76063dbdf967c44b2d7b6e94d3fdf65f70fc252f65c9'),
    'wlroots': ('0.20.2', 'https://gitlab.freedesktop.org/wlroots/wlroots/-/archive/0.20.2/wlroots-0.20.2.tar.gz',
                '972c7ac44b17828f4702bfae7cd8347346a3fb5b2c1076cfa2c3fcedac5ec343'),
    'libsfdo': ('0.1.4', 'https://gitlab.freedesktop.org/vyivel/libsfdo/-/archive/v0.1.4/libsfdo-v0.1.4.tar.gz',
                '9d74a9bff1f872e38ab662d8e2b5f6ecd404d7f82f84e9c324013f856688fa2d'),
}
REQUIREMENTS = {
    'wayland-server': '1.24.0', 'wayland-client': '1.24.0', 'wayland-scanner': '1.24.0',
    'wayland-protocols': '1.47', 'libdrm': '2.4.129', 'xkbcommon': '1.8.0',
    'pixman-1': '0.43.0', 'libinput': '1.26', 'xwayland': '21.1.9',
    'libseat': '0.2', 'libdisplay-info': '0.2.0',
}
LIBRARIES = ['gbm', 'egl', 'glesv2', 'libudev', 'hwdata', 'xcb', 'xcb-composite',
             'xcb-ewmh', 'xcb-icccm', 'xcb-render', 'xcb-res', 'xcb-xfixes',
             'xcb-dri3', 'xcb-present', 'xcb-randr', 'xcb-shm', 'xcb-renderutil', 'xcb-xinput',
             'libxml-2.0', 'glib-2.0', 'cairo', 'pangocairo', 'libpng', 'librsvg-2.0']


def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def preflight():
    missing = [name for name in ['meson', 'ninja', 'cc', 'pkg-config', 'Xwayland', 'readelf', 'msgfmt']
               if not shutil.which(name)]
    if not shutil.which('pkg-config'):
        return missing
    for name in LIBRARIES + list(REQUIREMENTS):
        command = ['pkg-config', '--exists', name]
        if name in REQUIREMENTS:
            command = ['pkg-config', '--atleast-version=' + REQUIREMENTS[name], name]
        if subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode:
            missing.append(name + ('>=' + REQUIREMENTS[name] if name in REQUIREMENTS else ''))
    return missing


def fetch(name, cache):
    version, url, digest = SOURCES[name]
    archive = cache / f'{name}-{version}.tar.gz'
    if not archive.exists():
        temporary = archive.with_suffix('.download')
        try:
            with urllib.request.urlopen(url, timeout=45) as response, temporary.open('wb') as out:
                shutil.copyfileobj(response, out)
            temporary.replace(archive)
        finally:
            temporary.unlink(missing_ok=True)
    if hashlib.sha256(archive.read_bytes()).hexdigest() != digest:
        raise RuntimeError(f'Checksum incorrecto: {archive}; no se compila ni activa el runtime')
    return archive


def extract(archive, destination):
    with tarfile.open(archive) as tar:
        tar.extractall(destination, filter='data')
    directories = list(destination.iterdir())
    if len(directories) != 1 or not directories[0].is_dir():
        raise RuntimeError('El archivo fuente no tiene un directorio raíz único')
    return directories[0]


def validate(prefix):
    binary = prefix / 'bin/labwc'
    version = subprocess.check_output([str(binary), '--version'], text=True).strip()
    if not version.startswith('labwc 0.20.3 ') or 'wlroots-0.20.2' not in version:
        raise RuntimeError(f'Runtime inesperado: {version}')
    dynamic = subprocess.check_output(['readelf', '-d', str(binary)], text=True)
    # wlroots and libsfdo must be statically linked. The host graphics stack remains dynamic.
    if any(name in dynamic for name in ['libwlroots', 'libsfdo', '(RPATH)', '(RUNPATH)']):
        raise RuntimeError('El runtime depende de bibliotecas privadas dinámicas o de un rpath')
    return version


def os_identity(text):
    values = dict(line.split('=', 1) for line in text.splitlines() if '=' in line and not line.startswith('#'))
    return tuple(values.get(key, '').strip('"') for key in ['ID', 'VERSION_ID'])


def import_runtime(archive, final, revision):
    """A local distribution artifact must match this recipe and the host base."""
    final.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='.import-', dir=final.parent) as temporary:
        tree = extract(archive, Path(temporary))
        manifest = json.loads((tree / 'manifest.json').read_text())
        if manifest['architecture'] != platform.machine() or manifest['identity_bridge'] != revision:
            raise RuntimeError('El archivo no corresponde a esta arquitectura o revisión del runtime')
        if os_identity(manifest['os_release']) != os_identity(Path('/etc/os-release').read_text()):
            raise RuntimeError('El archivo no corresponde a la misma distribución y versión del anfitrión')
        if hashlib.sha256((tree / 'bin/labwc').read_bytes()).hexdigest() != manifest['binary_sha256']:
            raise RuntimeError('El ejecutable del archivo no coincide con su manifiesto')
        for key, (version, _url, digest) in SOURCES.items():
            source = tree / 'share/arenade-runtime/sources' / f'{key}-{version}.tar.gz'
            if hashlib.sha256(source.read_bytes()).hexdigest() != digest:
                raise RuntimeError(f'Las fuentes correspondientes de {key} no coinciden')
        validate(tree)
        if final.exists():
            raise RuntimeError(f'Destino incompleto existente: {final}; no se sobrescribe')
        tree.rename(final)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true', help='Solo comprobar dependencias')
    parser.add_argument('--prepare-only', action='store_true', help='Preparar sin seleccionar para el próximo inicio')
    parser.add_argument('--export-archive', type=Path, help='Exportar runtime y fuentes para la misma distribución/arquitectura')
    parser.add_argument('--import-archive', type=Path, help='Importar un archivo local construido para esta distribución y revisión')
    parser.add_argument('--prefix', type=Path, default=Path(os.environ.get('XDG_DATA_HOME', Path.home() / '.local/share')) / 'arenade/runtime')
    parser.add_argument('--cache', type=Path, default=Path(os.environ.get('XDG_CACHE_HOME', Path.home() / '.cache')) / 'arenade/runtime-sources')
    args = parser.parse_args()
    prefix = args.prefix.expanduser().resolve()
    revision = hashlib.sha256((ROOT / 'scripts/patch-labwc-runtime.py').read_bytes()
                              + (ROOT / 'dist/labwc/arenade-toplevel-identity-v1.xml').read_bytes()
                              + Path(__file__).read_bytes()).hexdigest()[:12]
    base = '-'.join(os_identity(Path('/etc/os-release').read_text()))
    base = ''.join(c if c.isalnum() or c in '._-' else '_' for c in base)
    name = f'labwc-0.20.3-wlroots-0.20.2-{base}-{platform.machine()}-{revision}'
    final = prefix / name
    if not args.check and (final / 'manifest.json').is_file():
        manifest = json.loads((final / 'manifest.json').read_text())
        if os_identity(manifest['os_release']) != os_identity(Path('/etc/os-release').read_text()):
            raise RuntimeError('El runtime existente fue construido para otra distribución')
        if hashlib.sha256((final / 'bin/labwc').read_bytes()).hexdigest() != manifest['binary_sha256']:
            raise RuntimeError('El ejecutable privado no coincide con su manifiesto')
        validate(final)
    elif args.import_archive and not args.check:
        import_runtime(args.import_archive.expanduser().resolve(), final, revision)
    else:
        missing = preflight()
        if missing:
            raise RuntimeError('Faltan herramientas/dependencias de desarrollo: ' + ', '.join(missing)
                               + '. Para instalar las dependencias y continuar, ejecuta ./scripts/install.sh --install-deps'
                               + ' (conserva las demás opciones que hayas usado).'
                               + ' Para instalar solo las dependencias del runtime, ejecuta ./scripts/install-runtime-deps.sh.'
                               + ' Usa los repositorios de tu distribución; no mezcles repositorios.')
        if args.check:
            print('Dependencias del runtime privado disponibles')
            return
        cache = args.cache.expanduser().resolve()
        cache.mkdir(parents=True, exist_ok=True)
        archives = {key: fetch(key, cache) for key in SOURCES}
        prefix.mkdir(parents=True, exist_ok=True)
        # Build data is disposable; the immutable destination appears only after validation.
        with tempfile.TemporaryDirectory(prefix='arenade-runtime-') as temporary:
            work = Path(temporary)
            for key in SOURCES:
                (work / key).mkdir()
            labwc = extract(archives['labwc'], work / 'labwc')
            for key in ['wlroots', 'libsfdo']:
                tree = extract(archives[key], work / key)
                shutil.move(tree, labwc / 'subprojects' / key)
            spec = importlib.util.spec_from_file_location('labwc_patcher', ROOT / 'scripts/patch-labwc-runtime.py')
            patcher = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(patcher)
            patcher.patch(labwc, ROOT)
            build = work / 'build'
            run('meson', 'setup', str(build), str(labwc), '--prefix=' + str(final),
                '--libdir=lib', '--buildtype=minsize', '-Ddebug=false', '-Dstrip=true', '--default-library=static', '--wrap-mode=nodownload',
                '--force-fallback-for=wlroots-0.20,libsfdo-basedir,libsfdo-desktop,libsfdo-icon',
                '-Dman-pages=disabled', '-Dsystemd-session=disabled', '-Dlabnag=disabled', '-Dnls=enabled',
                '-Dxwayland=enabled', '-Dsvg=enabled', '-Dicon=enabled',
                '-Dwlroots:examples=false', '-Dwlroots:renderers=gles2',
                '-Dwlroots:backends=drm,libinput,x11', '-Dwlroots:allocators=gbm',
                '-Dwlroots:session=enabled', '-Dwlroots:libliftoff=disabled', '-Dwlroots:color-management=disabled',
                '-Dlibsfdo:examples=false', '-Dlibsfdo:tests=false')
            run('meson', 'compile', '-C', str(build), '-j', '1')
            stage = work / 'destdir'
            run('meson', 'install', '-C', str(build), '--no-rebuild', '--destdir', str(stage))
            staged = stage / final.relative_to('/')
            # Ship the compositor and its resources/licenses, not SDK headers or static archives.
            shutil.rmtree(staged / 'include', ignore_errors=True)
            shutil.rmtree(staged / 'lib', ignore_errors=True)
            licenses = staged / 'share/licenses/arenade-runtime'
            licenses.mkdir(parents=True)
            for key in SOURCES:
                tree = labwc if key == 'labwc' else labwc / 'subprojects' / key
                source = next((p for p in [tree / 'LICENSE', tree / 'COPYING'] if p.is_file()), None)
                if source is None:
                    raise RuntimeError(f'Falta licencia de {key}')
                shutil.copy2(source, licenses / (key + '.txt'))
            corresponding_source = staged / 'share/arenade-runtime/sources'
            corresponding_source.mkdir(parents=True)
            for archive in archives.values():
                shutil.copy2(archive, corresponding_source / archive.name)
            for recipe in ['build-labwc-runtime.py', 'build-labwc-runtime.sh', 'patch-labwc-runtime.py']:
                (corresponding_source / 'scripts').mkdir(exist_ok=True)
                shutil.copy2(ROOT / 'scripts' / recipe, corresponding_source / 'scripts' / recipe)
            (corresponding_source / 'dist/labwc').mkdir(parents=True)
            shutil.copy2(ROOT / 'dist/labwc/arenade-toplevel-identity-v1.xml', corresponding_source / 'dist/labwc')
            version = validate(staged)
            manifest = dict(version=version, sources=SOURCES, identity_bridge=revision,
                            architecture=platform.machine(), libc=platform.libc_ver(),
                            os_release=Path('/etc/os-release').read_text(),
                            binary_sha256=hashlib.sha256((staged / 'bin/labwc').read_bytes()).hexdigest())
            (staged / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
            if final.exists():
                raise RuntimeError(f'Destino incompleto existente: {final}; no se sobrescribe')
            with tempfile.TemporaryDirectory(prefix='.install-', dir=prefix) as installation:
                prepared = Path(installation) / name
                shutil.copytree(staged, prepared)
                prepared.rename(final)
    if args.export_archive:
        archive = args.export_archive.expanduser().resolve()
        if archive.is_relative_to(final):
            raise RuntimeError('El archivo de distribución debe estar fuera del runtime exportado')
        archive.parent.mkdir(parents=True, exist_ok=True)
        temporary_archive = archive.with_name(archive.name + '.partial')
        try:
            with tarfile.open(temporary_archive, 'w:gz') as tar:
                tar.add(final, arcname=name)
            temporary_archive.replace(archive)
        finally:
            temporary_archive.unlink(missing_ok=True)
        print(f'Runtime y fuentes exportados: {archive}')
    if args.prepare_only:
        print(f'Runtime privado validado, todavía sin seleccionar: {final}')
        return
    # Atomic selection; an existing/running compositor is never restarted.
    current = prefix / 'current'
    old = current.resolve() if current.is_symlink() else None
    temporary_link = prefix / '.current-new'
    temporary_link.unlink(missing_ok=True)
    temporary_link.symlink_to(name, target_is_directory=True)
    temporary_link.replace(current)
    if old is not None and old != final:
        previous = prefix / 'previous'
        previous.unlink(missing_ok=True)
        previous.symlink_to(old.name, target_is_directory=True)
    print(f'Runtime privado preparado: {current}\nSe usará en el próximo inicio de ArenaDE.')


if __name__ == '__main__':
    try:
        main()
    except (RuntimeError, OSError, ValueError, KeyError, tarfile.TarError, subprocess.CalledProcessError) as error:
        raise SystemExit(f'Error del runtime privado: {error}')
