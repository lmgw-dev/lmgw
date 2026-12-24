#!/usr/bin/env python3
"""A minimal org.kde.StatusNotifierWatcher on the nested session's bus, so the shell's tray icon
registers and its menu can be read; prints one REG line per registration.

Usage: scripts/kwin-nested/in.sh python3 scripts/kwin-nested/snw.py     (it must run inside the nested
session: the check below refuses any bus that is not the nested one). Stop it by PID.
Needs python3-dbus and PyGObject.
"""
import os

import dbus
import dbus.mainloop.glib
import dbus.service
from gi.repository import GLib

assert "/nest/run/bus" in os.environ.get("DBUS_SESSION_BUS_ADDRESS", ""), \
    "not the nested session's bus: run it through scripts/kwin-nested/in.sh"
dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
name = dbus.service.BusName("org.kde.StatusNotifierWatcher", bus)
IFACE = "org.kde.StatusNotifierWatcher"


class Watcher(dbus.service.Object):
    items = []

    def props(self):
        return {"RegisteredStatusNotifierItems": dbus.Array(self.items, signature="s"),
                "IsStatusNotifierHostRegistered": True, "ProtocolVersion": 0}

    @dbus.service.method(IFACE, in_signature="s", out_signature="", sender_keyword="sender")
    def RegisterStatusNotifierItem(self, service, sender=None):
        full = service if service.startswith(":") or "/" not in service else sender + service
        if service.startswith("/"):
            full = sender + service
        self.items.append(full)
        print("REG", service, sender, flush=True)
        self.StatusNotifierItemRegistered(full)

    @dbus.service.method(IFACE, in_signature="s", out_signature="")
    def RegisterStatusNotifierHost(self, s):
        pass

    @dbus.service.signal(IFACE, signature="s")
    def StatusNotifierItemRegistered(self, s):
        pass

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="ss", out_signature="v")
    def Get(self, i, p):
        return self.props()[p]

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="s", out_signature="a{sv}")
    def GetAll(self, i):
        return self.props()


Watcher(bus, "/StatusNotifierWatcher")
GLib.MainLoop().run()
