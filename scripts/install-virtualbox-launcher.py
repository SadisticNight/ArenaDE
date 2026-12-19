#!/usr/bin/env python3
"""Install VirtualBox desktop overrides with a private D-Bus session and Qt XCB."""
import os
from pathlib import Path
import re
import sys

applications = Path(sys.argv[1])
backup = Path(sys.argv[2])
roots = [applications]
roots.extend(
    Path(directory) / "applications"
    for directory in os.environ.get("XDG_DATA_DIRS", "/usr/local/share:/usr/share").split(":")
    if directory
)
seen = set()
for root in roots:
    for source in sorted(root.glob("*.desktop")):
        if source.stem.casefold() not in {"virtualbox", "org.virtualbox.virtualbox"}:
            continue
        if source.name in seen:
            continue
        seen.add(source.name)
        original = source.read_text()
        lines = []
        for line in original.splitlines():
            match = re.match(r"^Exec\s*=\s*(.+)$", line)
            if match:
                command = match[1]
                # Normalize our own wrapper before reapplying it on upgrades.
                command = re.sub(r"^dbus-run-session\s+--\s+", "", command)
                # Remove an earlier backend assignment so the new value takes effect.
                command = re.sub(
                    r"""(?<!\S)QT_QPA_PLATFORM=(?:"[^"]*"|'[^']*'|\S+)\s*""",
                    "", command,
                ).strip()
                if command.startswith("env "):
                    command = command[4:].lstrip()
                line = "Exec=dbus-run-session -- env QT_QPA_PLATFORM=xcb " + command
            lines.append(line)
        updated = "\n".join(lines) + "\n"
        if updated == original:
            continue
        destination = applications / source.name
        if destination.is_file():
            backup.mkdir(parents=True, exist_ok=True)
            (backup / source.name).write_text(destination.read_text())
        destination.write_text(updated)
        print("VirtualBox configurado con sesión D-Bus propia y Qt XCB en", destination)
