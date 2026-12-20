#!/usr/bin/env python3
"""Regression checks for session inheritance and the tray's actual D-Bus traffic.

Run after building release binaries. D-Bus tests use a private bus and require
python3-dbus/python3-gi, never the host's NetworkManager.
"""
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]


class SessionEnvironment(unittest.TestCase):
    def test_start_does_not_inject_allocator_or_disable_gvfs(self):
        with tempfile.TemporaryDirectory(prefix="arenade-env-") as directory:
            home = Path(directory)
            bindir = home / ".local/bin"
            bindir.mkdir(parents=True)
            session = bindir / "rx-session"
            session.write_text('#!/bin/sh\n[ "${1:-}" = --print-env ] && exit 0\nenv\n')
            session.chmod(0o755)
            for name in ("dbus-send", "dbus-update-activation-environment", "systemctl"):
                stub = bindir / name
                stub.write_text("#!/bin/sh\nexit 0\n")
                stub.chmod(0o755)
            env = os.environ.copy()
            for key in ("MALLOC_ARENA_MAX", "GIO_USE_VFS", "GVFS_DISABLE_FUSE"):
                env.pop(key, None)
            env.update(HOME=directory, XDG_CONFIG_HOME=str(home / "config"),
                       DBUS_SESSION_BUS_ADDRESS="unix:path=/unused-test-bus",
                       WAYLAND_DISPLAY="test-wayland")
            child = subprocess.run([str(ROOT / "dist/arenade-start")], env=env,
                                   capture_output=True, text=True, check=True, timeout=10)
            values = dict(line.split("=", 1) for line in child.stdout.splitlines() if "=" in line)
            for key in ("MALLOC_ARENA_MAX", "GIO_USE_VFS", "GVFS_DISABLE_FUSE"):
                self.assertNotIn(key, values)


class NetworkTraffic(unittest.TestCase):
    def test_status_query_and_signal_bursts(self):
        import dbus
        import dbus.service
        from dbus.mainloop.glib import DBusGMainLoop
        from gi.repository import GLib
        DBusGMainLoop(set_as_default=True)
        service = "org.freedesktop.NetworkManager"
        root = "/org/freedesktop/NetworkManager"
        active = root + "/ActiveConnection/1"
        device = root + "/Devices/1"
        ap = root + "/AccessPoint/1"
        calls = []

        class Properties(dbus.service.Object):
            def __init__(self, owner, path):
                self.object_path = path
                super().__init__(owner, path)

            @dbus.service.method("org.freedesktop.DBus.Properties", in_signature="s", out_signature="a{sv}")
            def GetAll(self, interface):
                calls.append((self.object_path, "GetAll", str(interface)))
                if self.object_path == root:
                    return {"State": dbus.UInt32(70), "Connectivity": dbus.UInt32(4),
                            "NetworkingEnabled": True, "WirelessEnabled": True,
                            "PrimaryConnectionType": "802-11-wireless",
                            "PrimaryConnection": dbus.ObjectPath(active),
                            "ActiveConnections": dbus.Array([dbus.ObjectPath(active)], signature="o"),
                            "Devices": dbus.Array([dbus.ObjectPath(device)], signature="o")}
                if self.object_path == active:
                    return {"Id": "Regression WiFi", "Type": "802-11-wireless", "Vpn": False}
                if self.object_path == device:
                    return {"DeviceType": dbus.UInt32(2), "ActiveConnection": dbus.ObjectPath(active)}
                if self.object_path == ap:
                    return {"Ssid": dbus.ByteArray(b"Regression WiFi"), "Strength": dbus.Byte(82)}
                raise AssertionError(self.object_path)

            @dbus.service.method("org.freedesktop.DBus.Properties", in_signature="ss", out_signature="v")
            def Get(self, interface, property_name):
                calls.append((self.object_path, "Get", str(property_name)))
                if self.object_path == device and property_name == "ActiveAccessPoint":
                    return dbus.ObjectPath(ap)
                raise AssertionError((interface, property_name))

            @dbus.service.signal("org.freedesktop.DBus.Properties", signature="sa{sv}as")
            def PropertiesChanged(self, interface, changed, invalidated):
                pass

        bus_process = subprocess.Popen(["dbus-daemon", "--session", "--nofork", "--print-address=1"],
                                       stdout=subprocess.PIPE, text=True)
        child = None
        failures = []
        loop = GLib.MainLoop()
        try:
            address = bus_process.stdout.readline().strip()
            bus = dbus.bus.BusConnection(address)
            owner = dbus.service.BusName(service, bus=bus)
            objects = {path: Properties(owner, path) for path in (root, active, device, ap)}
            env = os.environ.copy()
            env.update(DBUS_SYSTEM_BUS_ADDRESS=address, DBUS_SESSION_BUS_ADDRESS=address)
            binary = ROOT / "target/release/rx-net"

            def exercise():
                nonlocal child
                try:
                    once = subprocess.run([str(binary), "--once"], env=env, capture_output=True,
                                          text=True, timeout=10, check=True)
                    self.assertIn("Regression WiFi", once.stdout)
                    self.assertEqual(len(calls), 5, calls)
                    self.assertEqual([row[0] for row in calls], [root, active, device, device, ap])
                    calls.clear()
                    child = subprocess.Popen([str(binary)], env=env, stdout=subprocess.DEVNULL,
                                             stderr=subprocess.DEVNULL)
                    time.sleep(1.5)
                    self.assertIsNone(child.poll())
                    initial = len(calls)
                    self.assertEqual(initial, 5, calls)

                    def noise():
                        for _ in range(200):
                            objects[ap].PropertiesChanged(service + ".AccessPoint", {"Strength": dbus.Byte(40)}, [])
                            objects[device].PropertiesChanged(service + ".Device.Wireless", {"LastScan": dbus.Int64(42)}, [])
                        return False
                    GLib.idle_add(noise)
                    time.sleep(1)
                    self.assertEqual(len(calls), initial, calls)

                    def relevant_burst():
                        for _ in range(100):
                            objects[root].PropertiesChanged(service, {"Connectivity": dbus.UInt32(4)}, [])
                        return False
                    GLib.idle_add(relevant_burst)
                    time.sleep(1)
                    self.assertEqual(len(calls), initial + 5, calls)
                    self.assertIsNone(child.poll())
                except BaseException as error:
                    failures.append(error)
                finally:
                    GLib.idle_add(loop.quit)
            thread = threading.Thread(target=exercise)
            thread.start()
            loop.run()
            thread.join()
            if failures:
                raise failures[0]
        finally:
            if child is not None:
                child.terminate()
                child.wait(timeout=5)
            bus_process.terminate()
            bus_process.wait(timeout=5)
            bus_process.stdout.close()


if __name__ == "__main__":
    unittest.main()
