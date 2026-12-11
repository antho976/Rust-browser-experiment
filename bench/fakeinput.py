"""Pointer, wheel and key input for a private test compositor.

A small Wayland client of KWin's `org_kde_kwin_fake_input`. It only works on a compositor
started with KWIN_WAYLAND_NO_PERMISSION_CHECKS=1, which is how `rest.py` starts its own; it is
never pointed at a desktop. Coordinates are the output's.
"""
import os
import socket
import struct


def _string(text):
    raw = text.encode() + b"\0"
    return struct.pack("<I", len(raw)) + raw + b"\0" * (-len(raw) % 4)


def _fixed(value):
    return struct.pack("<i", int(round(value * 256)))


def _uint(value):
    return struct.pack("<I", value)


class FakeInput:
    def __init__(self, display):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(os.path.join(os.environ["XDG_RUNTIME_DIR"], display))
        self.buf = b""
        self.next_id = 3
        self._send(1, 1, _uint(2))  # wl_display.get_registry, as object 2
        found = None
        for obj, op, body in self._sync():
            if obj == 2 and op == 0:  # wl_registry.global
                name, length = struct.unpack("<II", body[:8])
                interface = body[8:8 + length - 1].decode()
                version = struct.unpack("<I", body[8 + length + (-length % 4):][:4])[0]
                if interface == "org_kde_kwin_fake_input":
                    found = (name, version)
        if not found:
            raise RuntimeError("this compositor has no org_kde_kwin_fake_input")
        self.fake = self._new_id()
        self._send(2, 0, _uint(found[0]) + _string("org_kde_kwin_fake_input")
                   + _uint(min(found[1], 5)) + _uint(self.fake))
        self._send(self.fake, 0, _string("wisp bench") + _string("drives a private test compositor"))
        self._sync()

    def _new_id(self):
        self.next_id += 1
        return self.next_id - 1

    def _send(self, obj, op, body=b""):
        self.sock.sendall(struct.pack("<II", obj, (8 + len(body)) << 16 | op) + body)

    def _sync(self):
        """Round trip: everything sent so far has been handled when this returns."""
        callback = self._new_id()
        self._send(1, 0, _uint(callback))
        events = []
        while True:
            while len(self.buf) >= 8:
                obj, word = struct.unpack("<II", self.buf[:8])
                size = word >> 16
                if len(self.buf) < size:
                    break
                events.append((obj, word & 0xFFFF, self.buf[8:size]))
                self.buf = self.buf[size:]
                if obj == callback:
                    return events
            self.buf += self.sock.recv(65536)

    def move(self, x, y):
        self._send(self.fake, 9, _fixed(x) + _fixed(y))  # pointer_motion_absolute
        self._sync()

    def wheel(self, down):
        """Scroll vertically by `down` (negative is up), as one wheel event."""
        self._send(self.fake, 3, _uint(0) + _fixed(down))  # axis: vertical
        self._sync()

    def key(self, code, pressed):
        """An evdev key code, pressed or released."""
        self._send(self.fake, 10, _uint(code) + _uint(1 if pressed else 0))
        self._sync()
