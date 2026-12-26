#!/usr/bin/env python3
"""A pretended screen reader: what Sonkore tells one, and whether it obeys it.

    tools/screen-reader.py --app target/debug/sonkore [--against OTHER] [--print]

There is no reader nor D-Bus server where the tests run, so this is both: the
app is started by tools/ui-live.py with a session bus of its own, which is this
program. It says that a reader is listening, walks what the app offers
(AT-SPI), writes into the search box and looks at it again. With --against,
the texts of two builds are compared.
"""
import argparse, os, socket, struct, subprocess, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
READER = ":1.99"
A11Y = "org.a11y.atspi."
CALL, REPLY, ERROR, SIGNAL = 1, 2, 3, 4


# --- D-Bus's own way of writing values ------------------------------------------

def one(sig):
    """The first whole type of a signature, and the rest."""
    c = sig[0]
    if c == "a":
        first, rest = one(sig[1:])
        return "a" + first, rest
    if c in "({":
        depth = 0
        for i, k in enumerate(sig):
            depth += (k in "({") - (k in ")}")
            if depth == 0:
                return sig[: i + 1], sig[i + 1 :]
    return c, sig[1:]


def split(sig):
    out = []
    while sig:
        first, sig = one(sig)
        out.append(first)
    return out


FIXED = {"y": "B", "b": "I", "n": "h", "q": "H", "i": "i", "u": "I", "x": "q", "t": "Q", "d": "d", "h": "I"}


def align_of(t):
    if t[0] in FIXED:
        return struct.calcsize(FIXED[t[0]])
    return {"s": 4, "o": 4, "a": 4, "g": 1, "v": 1}.get(t[0], 8)


def write(out, t, v):
    out.extend(b"\0" * (-len(out) % align_of(t)))
    if t in FIXED:
        out.extend(struct.pack("<" + FIXED[t], v))
    elif t in "so":
        b = v.encode()
        out.extend(struct.pack("<I", len(b)) + b + b"\0")
    elif t == "g":
        out.extend(bytes([len(v)]) + v.encode() + b"\0")
    elif t == "v":
        write(out, "g", v[0])
        write(out, v[0], v[1])
    elif t[0] == "a":
        at = len(out)
        out.extend(b"\0" * 4)
        out.extend(b"\0" * (-len(out) % align_of(t[1:])))
        start = len(out)
        for x in v.items() if isinstance(v, dict) else v:
            write(out, t[1:], x)
        out[at : at + 4] = struct.pack("<I", len(out) - start)
    else:
        for k, x in zip(split(t[1:-1]), v):
            write(out, k, x)


class Read:
    def __init__(self, data, at=0, order="<"):
        self.data, self.at, self.order = data, at, order

    def value(self, t):
        self.at += -self.at % align_of(t)
        if t in FIXED:
            f = self.order + FIXED[t]
            v = struct.unpack_from(f, self.data, self.at)[0]
            self.at += struct.calcsize(f)
            return bool(v) if t == "b" else v
        if t in "sog":
            n = self.value("y" if t == "g" else "u")
            v = self.data[self.at : self.at + n].decode()
            self.at += n + 1
            return v
        if t == "v":
            return self.value(self.value("g"))
        if t[0] == "a":
            n = self.value("u")
            self.at += -self.at % align_of(t[1:])
            end, out = self.at + n, []
            while self.at < end:
                out.append(self.value(t[1:]))
            return dict(out) if t[1] == "{" else out
        return tuple(self.value(k) for k in split(t[1:-1]))


# --- The bus --------------------------------------------------------------------

class Peer:
    """One connection of the app."""

    def __init__(self, bus, sock, number):
        self.bus, self.sock, self.name = bus, sock, f":1.{number}"
        self.serial, self.lock = 0, threading.Lock()
        self.waiting, self.answers = {}, {}

    def send(self, kind, sig="", body=(), **fields):
        numbers = {"path": (1, "o"), "interface": (2, "s"), "member": (3, "s"), "error": (4, "s"),
                   "reply": (5, "u"), "destination": (6, "s"), "sender": (7, "s")}
        b = bytearray()
        for t, v in zip(split(sig), body):
            write(b, t, v)
        heads = [(numbers[k][0], (numbers[k][1], v)) for k, v in fields.items()]
        if sig:
            heads.append((8, ("g", sig)))
        with self.lock:
            self.serial += 1
            serial = self.serial
            h = bytearray(struct.pack("<cBBBII", b"l", kind, 0, 1, len(b), serial))
            write(h, "a(yv)", heads)
            h.extend(b"\0" * (-len(h) % 8))
            if kind == CALL:
                self.waiting[serial] = threading.Event()
            self.sock.sendall(h + b)
        return serial

    def call(self, path, interface, member, sig="", *body, timeout=5):
        n = self.send(CALL, sig, body, path=path, interface=interface, member=member,
                      destination=self.name, sender=READER)
        if not self.waiting[n].wait(timeout):
            raise TimeoutError(f"{interface}.{member} at {path}: no answer in {timeout} s")
        kind, out = self.answers.pop(n)
        if kind == ERROR:
            raise RuntimeError(f"{interface}.{member} at {path}: {out}")
        return out[0] if len(out) == 1 else out

    def get(self, path, interface, name):
        return self.call(path, "org.freedesktop.DBus.Properties", "Get", "ss", interface, name)

    def serve(self):
        f = self.sock.makefile("rb")
        f.read(1)
        while True:
            line = f.readline().strip()
            if line.startswith(b"AUTH"):
                self.sock.sendall(b"OK " + b"0123456789abcdef" * 2 + b"\r\n")
            elif line.startswith(b"NEGOTIATE"):
                self.sock.sendall(b"AGREE_UNIX_FD\r\n")
            elif line == b"BEGIN":
                break
            elif not line:
                return
        while head := f.read(16):
            order = "<" if head[:1] == b"l" else ">"
            _, kind, _flags, _, size, serial, n = struct.unpack(order + "cBBBIII", head)
            rest = f.read(n + (-(n + 16) % 8))
            fields = dict(Read(head + rest, 12, order).value("a(yv)"))
            body = f.read(size)
            r = Read(body, 0, order)
            args = [r.value(t) for t in split(fields.get(8, ""))]
            if kind == CALL:
                self.answer(serial, fields, args)
            elif kind in (REPLY, ERROR) and fields.get(5) in self.waiting:
                self.answers[fields[5]] = (kind, args if kind == REPLY else (fields.get(4), args))
                self.waiting[fields[5]].set()
            elif kind == SIGNAL:
                self.bus.signals.append((time.time(), fields.get(2, "").replace(A11Y, ""), fields.get(3), fields.get(1), args))

    def answer(self, serial, fields, args):
        member, interface = fields.get(3), fields.get(2, "")
        found = {
            "Hello": ("s", [self.name]),
            "RequestName": ("u", [1]),
            "ReleaseName": ("u", [1]),
            "AddMatch": ("", []),
            "RemoveMatch": ("", []),
            "GetAddress": ("s", [self.bus.address]),
            "GetNameOwner": ("s", [READER]) if str(args[:1]).find("a11y") >= 0 else None,
            "NameHasOwner": ("b", [str(args[:1]).find("a11y") >= 0]),
            "Embed": ("(so)", [(READER, "/org/a11y/atspi/accessible/root")]),
            "GetRegisteredEvents": ("a(ss)", [[]]),
        }.get(member)
        if interface.endswith("Properties") and args[:1] == ["org.a11y.Status"]:
            on = {"IsEnabled": ("b", True), "ScreenReaderEnabled": ("b", True)}
            found = ("a{sv}", [on]) if member == "GetAll" else ("v", [on.get(args[-1], ("b", True))])
        if member == "Embed":
            self.bus.apps.append((self, args[0][1]))
        about = dict(reply=serial, destination=self.name, sender="org.freedesktop.DBus" if interface == "org.freedesktop.DBus" else READER)
        if found:
            self.send(REPLY, *found, **about)
        else:
            self.send(ERROR, "s", ["nobody here"], error="org.freedesktop.DBus.Error.ServiceUnknown", **about)


class Bus:
    def __init__(self, folder):
        path = f"{folder}/bus"
        self.address = f"unix:path={path}"
        self.apps, self.signals = [], []
        self.server = socket.socket(socket.AF_UNIX)
        self.server.bind(path)
        self.server.listen()
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        n = 1
        while True:
            s, _ = self.server.accept()
            threading.Thread(target=self.guard, args=(Peer(self, s, n),), daemon=True).start()
            n += 1

    def guard(self, peer):
        try:
            peer.serve()
        except (OSError, struct.error):
            pass


# --- The reader -----------------------------------------------------------------

ROLES = {23: "frame", 27: "image", 29: "label", 61: "text", 69: "window", 75: "application", 79: "entry", 116: "static"}

GONE = "told, but it is not there"


def tree(app, path):
    """(depth, role, name or text, path, place) of everything under `path`."""
    out = []

    def walk(p, depth):
        nonlocal out
        try:
            role = app.call(p, A11Y + "Accessible", "GetRole")
        except RuntimeError as e:
            if "Error.Unknown" not in str(e):
                raise
            return out.append((depth, GONE, "", p, None, []))
        role = ROLES.get(role, role)
        has = app.call(p, A11Y + "Accessible", "GetInterfaces")
        name = app.get(p, A11Y + "Accessible", "Name")
        if A11Y + "Text" in has:
            name = app.call(p, A11Y + "Text", "GetText", "ii", 0, -1)
        place = app.call(p, A11Y + "Component", "GetExtents", "u", 1) if A11Y + "Component" in has else None
        out.append((depth, role, name, p, place, has))
        for _, child in app.call(p, A11Y + "Accessible", "GetChildren"):
            walk(child, depth + 1)

    for _ in range(8):
        walk(path, 0)
        if not any(n[1] == GONE for n in out):
            break
        # It may have changed while it was read.
        out, last = [], out
        time.sleep(0.3)
    return out or last


def listen(app_file, scale):
    """Starts the app and reads it. (what it told, errors, the scenario's result)"""
    with tempfile.TemporaryDirectory(prefix="reader") as folder:
        bus = Bus(folder)
        name = f"reader-{Path(app_file).name}"
        steps = Path(folder) / f"{name}.txt"
        steps.write_text(
            f"env DBUS_SESSION_BUS_ADDRESS={bus.address}\nwindows 1\nwait 5\nstate search=Blue\n"
            "click 1074 795\nwindows 2\nwait 1\n"
            # The reader says when it has read it all: how long depends on the build.
            f"sh for i in $(seq 100); do [ -e {folder}/read ] && break; sleep 0.1; done\n")
        run = subprocess.Popen(
            [sys.executable, ROOT / "tools/ui-live.py", "--app", app_file, "--scales", str(scale), steps],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        wrong, first, second, settings = [], [], [], []
        end = time.time() + 25
        try:
            while not bus.apps and time.time() < end:
                time.sleep(0.05)
            if not bus.apps:
                raise RuntimeError("the app never said it was there")
            app, root = bus.apps[0]
            time.sleep(1.2)
            first = tree(app, root)
            # "entry" for one line; the box that says what to search.
            box = next((n for n in first if A11Y + "EditableText" in n[5]), None)
            if box is None:
                wrong.append("no field that can be written")
            else:
                app.call(box[3], A11Y + "Component", "GrabFocus")
                app.call(box[3], A11Y + "EditableText", "SetTextContents", "s", "Blue")
                time.sleep(1.0)
                second = tree(app, root)
                now = next((n for n in second if n[3] == box[3]), None)
                if now is None or now[2] != "Blue":
                    wrong.append(f"the field says {now and now[2]!r} after writing Blue")
                if not any(m == "TextChanged" for _, _, m, _, _ in bus.signals):
                    wrong.append("nobody was told that the text changed")
            time.sleep(4.5)
            if run.poll() is None:
                settings = tree(app, root)
        except Exception as e:  # noqa: BLE001 - whatever it is, it is the result
            wrong.append(f"{type(e).__name__}: {e}")
        (Path(folder) / "read").touch()
        text = run.communicate(timeout=40)[0]
        if run.returncode:
            wrong.append(text.strip()[-600:])
        return (first, second, settings), wrong


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--app", default=ROOT / "target/debug/sonkore")
    p.add_argument("--against", help="another build: both have to tell the same texts")
    p.add_argument("--scale", type=int, default=150)
    p.add_argument("--print", action="store_true", help="everything that was told")
    a = p.parse_args()
    # Both at once: each has its own bus and its own windows.
    with ThreadPoolExecutor() as pool:
        runs = [pool.submit(listen, b, a.scale) for b in (a.app, a.against) if b]
    trees, wrong = runs[0].result()
    names = ("the main window", "after searching", "with the settings open")
    for name, t in zip(names, trees):
        print(f"{name}: {len(t)} elements, {len({n[2] for n in t if n[2]})} different texts")
        if gone := sum(n[1] == GONE for n in t):
            wrong.append(f"{name}: {gone} elements that are not there any more")
        for n in t if a.print else ():
            print("   ", "  " * n[0], n[1], repr(n[2]), n[4] or "")
    if a.against:
        others, more = runs[1].result()
        wrong += [f"the other build: {m}" for m in more]
        for name, t, o in zip(names, trees, others):
            if gone := sum(n[1] == GONE for n in o):
                print(f"  {name}: the other tells {gone} elements that are not there")
            for what, x, y in (("only here", t, o), ("only in the other", o, t)):
                there = {n[2] for n in y}
                gone = [n[2] for n in x if n[2] and n[2] not in there]
                if gone:
                    print(f"  {name}, {what}: {gone[:12]}{' …' if len(gone) > 12 else ''}")
    for w in wrong:
        print("WRONG:", w)
    print("all good" if not wrong else "FAILED")
    return bool(wrong)


if __name__ == "__main__":
    sys.exit(main())
