#!/usr/bin/env python3
"""Exercise the private identity bridge on a dedicated smoke-test Wayland socket."""
import json
import os
from pathlib import Path
import socket
import struct


def uint(value):
    return struct.pack('=I', value)


def string(value):
    data = value.encode() + b'\0'
    return uint(len(data)) + data + b'\0' * (-len(data) % 4)


def read_string(data, offset=0):
    length, = struct.unpack_from('=I', data, offset)
    return data[offset + 4:offset + 3 + length].decode(), offset + 4 + ((length + 3) & ~3)


def main():
    if os.environ.get('ARENADE_PREVIEW_TEST') != '1':
        raise SystemExit('Only run in an isolated smoke-test session')
    connection = socket.socket(socket.AF_UNIX)
    connection.settimeout(8)
    connection.connect(str(Path(os.environ['XDG_RUNTIME_DIR']) / os.environ['WAYLAND_DISPLAY']))
    objects = {1: 'display', 2: 'registry', 3: 'sync'}
    globals_ = {}
    wlr = {}
    ext = {}
    identities = {}
    invalid = {}

    def send(obj, opcode, body=b''):
        connection.sendall(struct.pack('=II', obj, ((len(body) + 8) << 16) | opcode) + body)

    def receive_exact(size):
        chunks = bytearray()
        while len(chunks) < size:
            data = connection.recv(size - len(chunks))
            if not data:
                raise RuntimeError('Wayland disconnected')
            chunks.extend(data)
        return bytes(chunks)

    def dispatch_until(sync):
        while True:
            obj, header = struct.unpack('=II', receive_exact(8))
            opcode, length = header & 0xffff, header >> 16
            body = receive_exact(length - 8)
            kind = objects.get(obj)
            if obj == sync:
                return
            if kind == 'display' and opcode == 0:
                raise RuntimeError(f'Wayland protocol error: {body!r}')
            if kind == 'registry' and opcode == 0:
                name, = struct.unpack_from('=I', body)
                interface, offset = read_string(body, 4)
                version, = struct.unpack_from('=I', body, offset)
                globals_[interface] = (name, version)
            elif kind in ('wlr-manager', 'ext-list') and opcode == 0:
                child, = struct.unpack('=I', body)
                objects[child] = 'wlr-window' if kind == 'wlr-manager' else 'ext-window'
                (wlr if kind == 'wlr-manager' else ext)[child] = {}
            elif kind == 'wlr-window':
                if opcode in (0, 1):
                    value, _ = read_string(body)
                    wlr[obj]['title' if opcode == 0 else 'app'] = value
                elif opcode == 4:
                    size, = struct.unpack_from('=I', body)
                    states = {struct.unpack_from('=I', body, offset)[0] for offset in range(4, 4 + size, 4)}
                    wlr[obj]['minimized'] = 1 in states
                elif opcode == 5:
                    send(6, 1, uint(obj) + uint(obj))
            elif kind == 'ext-window' and opcode == 4:
                ext[obj]['identifier'], _ = read_string(body)
            elif kind == 'identity' and opcode == 0:
                cookie, = struct.unpack_from('=I', body)
                value, _ = read_string(body, 4)
                (invalid if cookie in (100, 101) else identities)[cookie] = value

    send(1, 1, uint(2))
    send(1, 0, uint(3))
    dispatch_until(3)
    for obj, interface, kind, version in [
            (4, 'zwlr_foreign_toplevel_manager_v1', 'wlr-manager', 3),
            (5, 'ext_foreign_toplevel_list_v1', 'ext-list', 1),
            (6, 'arenade_toplevel_identity_manager_v1', 'identity', 1)]:
        name, advertised = globals_[interface]
        objects[obj] = kind
        send(2, 0, uint(name) + string(interface) + uint(min(version, advertised)) + uint(obj))
    objects[7] = 'sync'
    send(1, 0, uint(7))
    dispatch_until(7)
    # Unknown IDs and objects that are not WLR toplevels must resolve to empty.
    send(6, 1, uint(123456) + uint(100))
    send(6, 1, uint(2) + uint(101))
    objects[8] = 'sync'
    send(1, 0, uint(8))
    dispatch_until(8)
    assert len(wlr) >= 3, wlr
    assert len(identities) == len(wlr), (wlr, identities)
    assert len(set(identities.values())) == len(wlr), identities
    assert all(value and value in {entry['identifier'] for entry in ext.values()} for value in identities.values())
    assert invalid == {100: '', 101: ''}, invalid
    if os.environ.get('ARENADE_PREVIEW_EXPECT_MINIMIZED') == '1':
        assert all(entry.get('minimized') for entry in wlr.values()), wlr
    duplicates = [entry for entry in wlr.values() if entry.get('app') == 'rx-terminal']
    assert len(duplicates) == 2 and duplicates[0]['title'] == duplicates[1]['title'], duplicates
    result = {'windows': wlr, 'identities': identities, 'invalid_objects': invalid}
    output = Path(os.environ['ARENADE_PREVIEW_TEST_OUTPUT'])
    output.mkdir(parents=True, exist_ok=True)
    (output / 'identities.json').write_text(json.dumps(result, indent=2) + '\n')
    print('Stable identities verified for duplicate Wayland windows and XWayland; invalid objects rejected')


if __name__ == '__main__':
    main()
