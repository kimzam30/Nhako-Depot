"""Drive Depot's real window the way a person would, through the accessibility tree (AT-SPI).

Runs inside the throwaway container from tests/gui/Dockerfile (start it with tests/gui/run.sh).
Each journey starts a fresh Depot, does what a user would do, and checks what they would see and
what changed on disk. Controls are found by their role and spoken name, so a button a screen
reader can't name can't be tested either: the a11y journey fails on those.

    python3 journeys.py [NAME...]   run journeys whose names contain any NAME (all by default)
"""

import json
import os
import shutil
import struct
import subprocess
import sys
import time
import traceback
from pathlib import Path

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402

DEPOT = "/opt/depot/depot"
HOME = Path.home()
OUT = Path("/out")
BUTTONS = {"push button", "toggle button", "check box", "radio button", "menu item"}


class Fail(Exception):
    pass


# Depots a journey has finished with; stopped after a failing journey's screenshot is taken
OPEN = []


# ---- finding things on screen ------------------------------------------------------------------


def on_screen(n):
    """Really drawn: GTK reports collapsed banners and hidden pages as "showing" too."""
    try:
        st = n.get_state_set()
        if not (st.contains(Atspi.StateType.SHOWING) and st.contains(Atspi.StateType.VISIBLE)):
            return False
        e = n.get_extents(Atspi.CoordType.WINDOW)
        return e.width > 1 and e.height > 1
    except Exception:
        return False


def walk(n, depth=0):
    if n is None or depth > 60:
        return
    yield n
    try:
        count = n.get_child_count()
    except Exception:
        return
    for i in range(count):
        try:
            c = n.get_child_at_index(i)
        except Exception:
            continue
        yield from walk(c, depth + 1)


def app_root():
    d = Atspi.get_desktop(0)
    for i in range(d.get_child_count()):
        a = d.get_child_at_index(i)
        if a is not None and a.get_name() == "depot":
            return a
    return None


def matches(n, name, role, prefix):
    try:
        nm = n.get_name() or ""
        if role and n.get_role_name() != role:
            return False
    except Exception:
        return False
    return nm.startswith(name) if prefix else nm == name


def find_now(name, role=None, prefix=False, last=False):
    """`last`: the one added most recently, e.g. a dialog's button over a page's button of the
    same name."""
    found = None
    for n in walk(app_root()):
        if matches(n, name, role, prefix) and on_screen(n):
            if not last:
                return n
            found = n
    return found


def find(name, role=None, prefix=False, timeout=15, last=False):
    end = time.time() + timeout
    while time.time() < end:
        n = find_now(name, role, prefix, last)
        if n is not None:
            return n
        time.sleep(0.25)
    raise Fail(f"didn't see {role or 'anything'} named {name!r}{' (prefix)' if prefix else ''}")


def gone(name, role=None, prefix=False, timeout=15):
    end = time.time() + timeout
    while time.time() < end:
        if find_now(name, role, prefix) is None:
            return
        time.sleep(0.25)
    raise Fail(f"{name!r} is still on screen")


def texts():
    """Every label on screen, for checking messages."""
    out = []
    for n in walk(app_root()):
        try:
            if n.get_role_name() == "label" and on_screen(n):
                out.append(n.get_name() or "")
        except Exception:
            pass
    return out


def see_text(fragment, timeout=20):
    end = time.time() + timeout
    while time.time() < end:
        if any(fragment in t for t in texts()):
            return
        time.sleep(0.3)
    raise Fail(f"no text containing {fragment!r}; on screen: {texts()[:40]}")


# ---- acting ------------------------------------------------------------------------------------


def xdo(*args):
    subprocess.run(["xdotool", *args], check=True)


def click(n):
    """Click the middle of a control, like a mouse would."""
    # GTK 4 doesn't know screen positions on X11; with no window manager in the container every
    # window sits at 0,0, so its window coordinates are screen coordinates
    e = n.get_extents(Atspi.CoordType.WINDOW)
    x, y = str(e.x + e.width // 2), str(e.y + e.height // 2)
    # GTK needs to see the pointer arrive (hover) before a single click activates a grid card
    xdo("mousemove", x, y)
    time.sleep(0.2)
    xdo("mousemove", x, str(int(y) + 1))
    time.sleep(0.2)
    xdo("click", "1")
    time.sleep(0.5)


def press(name, role=None, prefix=False, timeout=15, last=False):
    click(find(name, role, prefix, timeout, last))


def answer(name):
    """Press a button in the dialog on top (it comes after the page's own buttons)."""
    time.sleep(0.5)
    press(name, "push button", last=True)


def window_action(name):
    """Run one of the main window's own actions (`window.close`, `win.about`…), as the desktop
    does when it closes the window from outside: taskbar, Alt+F4, logging out."""
    frame = find("Depot", "frame")
    for i in range(frame.get_n_actions()):
        if frame.get_action_name(i) == name:
            frame.do_action(i)
            time.sleep(0.5)
            return
    raise Fail(f"the window has no action {name!r}")


def menu_item(label, timeout=10):
    """A main-menu item. GTK's popover menu puts the text on a label inside the item."""
    end = time.time() + timeout
    while time.time() < end:
        for n in walk(app_root()):
            try:
                if n.get_role_name() != "menu item" or not on_screen(n):
                    continue
                kids = [n.get_child_at_index(i) for i in range(n.get_child_count())]
                if any(k is not None and k.get_name() == label for k in walk_all(kids)):
                    return n
            except Exception:
                pass
        time.sleep(0.25)
    raise Fail(f"no menu item {label!r}")


def walk_all(nodes):
    for n in nodes:
        yield from walk(n)


# The main menu's items, in order. GTK's popover menu exposes no text for them over AT-SPI, so
# they're found by position (see the Orca checklist).
MENU = [
    "Install from File…",
    "Refresh",
    "Select Apps",
    "Check for Depot Updates",
    "Keyboard Shortcuts",
    "Privacy",
    "Report a Problem",
    "About Depot",
]


def menu_items(timeout=10):
    key("F10")
    end = time.time() + timeout
    while time.time() < end:
        items = [n for n in walk(app_root()) if n.get_role_name() == "menu item" and on_screen(n)]
        # items nest one level (item > item); keep the outer ones
        outer = [n for n in items if n.get_parent() is None or n.get_parent().get_role_name() != "menu item"]
        if len(outer) == len(MENU):
            return dict(zip(MENU, outer))
        time.sleep(0.25)
    raise Fail(f"the main menu didn't show its {len(MENU)} items")


def key(*keys):
    for k in keys:
        xdo("key", "--clearmodifiers", k)
        time.sleep(0.3)


def type_text(text):
    xdo("type", "--delay", "40", text)
    time.sleep(0.4)


def sensitive(n):
    return n.get_state_set().contains(Atspi.StateType.SENSITIVE)


def shot(name):
    OUT.mkdir(parents=True, exist_ok=True)
    png = OUT / f"{name}.png"
    subprocess.run(f"xwd -root -silent | xwdtopnm 2>/dev/null | pnmtopng > {png}", shell=True)
    return png


# ---- the app -----------------------------------------------------------------------------------


class Depot:
    def __init__(self, *args, env=None):
        e = dict(os.environ, GTK_A11Y="atspi", NO_AT_BRIDGE="0")
        e.update(env or {})
        self.log = open(OUT / "depot.log", "a")
        self.p = subprocess.Popen([DEPOT, *args], env=e, stdout=self.log, stderr=self.log)
        find("Depot", "frame", timeout=30)
        # the first scan has finished once "All apps" shows its count
        find("All apps, ", "list item", prefix=True, timeout=30)

    def close(self):
        # closed by the runner once a failure has been photographed
        OPEN.append(self)

    def stop(self):
        if self.p.poll() is None:
            self.p.terminate()
            try:
                self.p.wait(10)
            except subprocess.TimeoutExpired:
                self.p.kill()
        self.log.close()


def sh(cmd, check=True):
    return subprocess.run(cmd, shell=True, check=check, capture_output=True, text=True)


def deb_installed(pkg):
    r = sh(f"dpkg-query -W -f='${{Status}}' {pkg}", check=False)
    return r.returncode == 0 and "install ok installed" in r.stdout


def reinstall_demo_debs():
    for app in ("notes", "paint"):
        if not deb_installed(f"depot-demo-{app}"):
            sh(f"sudo dpkg -i /opt/demo-debs/depot-demo-{app}.deb")


def manual_app(name):
    """A hand-installed app in ~/.local/opt with a launcher."""
    d = HOME / ".local/opt" / name
    d.mkdir(parents=True, exist_ok=True)
    prog = d / name
    prog.write_bytes(b"\x7fELF fake program")
    prog.chmod(0o755)
    apps = HOME / ".local/share/applications"
    apps.mkdir(parents=True, exist_ok=True)
    (apps / f"{name}.desktop").write_text(
        f"[Desktop Entry]\nType=Application\nName={name.title()}\nExec={prog}\nIcon=applications-system\n"
    )
    return d


def tarball(name, hostile=False):
    work = Path(f"/tmp/build-{name}")
    shutil.rmtree(work, ignore_errors=True)
    (work / f"{name}-1.0").mkdir(parents=True)
    prog = work / f"{name}-1.0" / name
    prog.write_bytes(b"\x7fELF fake program")
    prog.chmod(0o755)
    dl = HOME / "Downloads"
    dl.mkdir(exist_ok=True)
    out = dl / f"{name}-1.0-linux-x86_64.tar.gz"
    if hostile:
        (work / "evil").write_text("x")
        sh(f"tar -czPf {out} -C {work}/{name}-1.0 ../evil")
    else:
        sh(f"tar -czf {out} -C {work} {name}-1.0")
    return out


def appimage(name):
    """A minimal AppImage: an ELF header whose section table ends where a squashfs starts."""
    root = Path(f"/tmp/build-ai-{name}")
    shutil.rmtree(root, ignore_errors=True)
    (root / "usr/share/icons/hicolor/64x64/apps").mkdir(parents=True)
    (root / f"{name}.desktop").write_text(
        f"[Desktop Entry]\nType=Application\nName={name.title()} Viewer\nExec=AppRun %F\nIcon={name}\nCategories=Graphics;\n"
    )
    (root / "usr/share/icons/hicolor/64x64/apps" / f"{name}.png").write_bytes(
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x40\0\0\0\x40"
    )
    (root / "AppRun").write_text("#!/bin/sh\ntouch /tmp/appimage-was-run\n")
    sq = Path(f"/tmp/{name}.sq")
    sh(f"mksquashfs {root} {sq} -quiet -noappend -all-root")
    head = bytearray(64)
    head[0:4] = b"\x7fELF"
    head[4], head[5], head[6] = 2, 1, 1
    head[8:11] = b"AI\x02"
    head[0x3A:0x3C] = struct.pack("<H", 64)
    head[0x3C:0x3E] = struct.pack("<H", 1)
    out = HOME / "Downloads" / f"{name.title()}-2.1-x86_64.AppImage"
    out.parent.mkdir(exist_ok=True)
    out.write_bytes(bytes(head) + sq.read_bytes())
    return out


def trash_has(name):
    files = HOME / ".local/share/Trash/files"
    return files.is_dir() and any(p.name.startswith(name) for p in files.iterdir())


# ---- journeys ----------------------------------------------------------------------------------


def j_cli_flags():
    """Every command-line option, without a window."""
    r = sh(f"{DEPOT} --version")
    assert r.stdout.startswith("depot "), r.stdout
    assert "--list-only" in sh(f"{DEPOT} --help").stdout
    inv = json.loads(sh(f"{DEPOT} --list-only").stdout)
    titles = [p["title"] for p in inv["packages"]]
    assert "Demo notes" in titles and inv["system_packages"], titles[:20]
    json.loads(sh(f"{DEPOT} --unused-runtimes").stdout)
    bad = sh(f"{DEPOT} --no-such-flag", check=False)
    assert bad.returncode == 2 and "unknown option" in bad.stderr, bad


def j_browse_and_search():
    reinstall_demo_debs()
    d = Depot()
    try:
        find("Demo notes", "label")
        find("Demo paint", "label")
        find("Deb apps, 2", "list item")
        key("ctrl+f")
        type_text("paint")
        gone("Demo notes", "label")
        find("Demo paint", "label")
        key("ctrl+a", "BackSpace")
        type_text("zzzz-nothing")
        press("Clear search", "push button")
        find("Demo notes", "label")
        # a category shows only its own apps
        press("Deb apps, 2", "list item")
        find("Demo paint", "label")
    finally:
        d.close()


def j_detail_and_back():
    reinstall_demo_debs()
    d = Depot()
    try:
        press("Demo notes", "label")
        find("Uninstall", "push button")
        see_text("depot-demo-notes")
        key("Escape")
        gone("Uninstall", "push button")
        find("Demo paint", "label")
    finally:
        d.close()


def j_menu_dialogs():
    d = Depot()
    try:
        # the menu has all its items (the items themselves fire these window actions)
        menu_items()
        key("Escape")
        window_action("win.about")
        see_text("kimzam30")
        key("Escape")
        gone("kimzam30", "label")
        window_action("win.privacy")
        find("Your privacy", timeout=10)
        answer("Close")
        gone("Your privacy")
        key("ctrl+question")
        time.sleep(1)
        key("Escape")
        find("Demo notes", "label")
    finally:
        d.close()


def j_uninstall_deb():
    reinstall_demo_debs()
    d = Depot()
    try:
        press("Demo notes", "label")
        press("Uninstall", "push button")
        # the confirmation names what goes, then the progress window says it worked
        see_text("Uninstall Demo notes?")
        answer("Uninstall")
        see_text("Demo notes was uninstalled", timeout=60)
        # it closes by itself unless the pointer rests on it, as ours does. Done has the keyboard
        # focus, so Enter presses it (GTK reports positions inside this sheet slightly off)
        if find_now("Done", "push button", last=True) is not None:
            key("Return")
        gone("Demo notes", "label", timeout=30)
        assert not deb_installed("depot-demo-notes"), "the package is still installed"
        find("Deb apps, 1", "list item", timeout=30)
    finally:
        d.close()
        reinstall_demo_debs()


def j_select_and_trash():
    manual_app("alpha")
    manual_app("beta")
    d = Depot()
    try:
        press("Select", "toggle button")
        press("Select all", "push button")
        see_text("4 selected")
        press("Select none", "push button")
        see_text("Tick the apps")
        press("Alpha", "label")
        see_text("1 selected")
        press("Beta", "label")
        see_text("2 selected")
        find("Select all", "push button")
        # ticks hidden by a search are still counted, and said to be
        key("ctrl+f")
        type_text("alpha")
        see_text("not shown here")
        key("ctrl+a", "BackSpace")
        press("Uninstall 2 apps", "push button")
        see_text("Move", timeout=30)
        answer("Move to Trash")
        see_text("2 apps were uninstalled", timeout=60)
        if find_now("Done", "push button", last=True) is not None:
            key("Return")
        gone("Alpha", "label", timeout=60)
        assert not (HOME / ".local/opt/alpha").exists() and not (HOME / ".local/opt/beta").exists()
        assert trash_has("alpha") and trash_has("beta"), "they went to the Trash"
    finally:
        d.close()


def j_install_tarball_keep():
    tb = tarball("gizmo")
    d = Depot(str(tb))
    try:
        find("Where should it go?", prefix=False)
        install = find("Install", "push button")
        assert not sensitive(install), "Install must wait for both answers"
        press("Unpack it and keep the download", prefix=False)
        assert not sensitive(find("Install", "push button")), "trust isn't ticked yet"
        press("I trust where this file came from", prefix=False)
        press("Install", "push button")
        find("Manual installs, ", "list item", prefix=True, timeout=60)
        find("Gizmo", "label", timeout=30)
        assert (HOME / ".local/opt/gizmo/gizmo").exists()
        assert (HOME / ".local/share/applications/depot-gizmo.desktop").exists()
        assert tb.exists(), "Keep leaves the download"
    finally:
        d.close()


def j_install_appimage_move():
    img = appimage("photon")
    d = Depot(str(img))
    try:
        find("Photon Viewer", "label")
        press("Move it to your Applications folder", prefix=False)
        press("I trust where this file came from", prefix=False)
        press("Install", "push button")
        find("AppImages, 1", "list item", timeout=60)
        assert (HOME / "Applications" / img.name).exists() and not img.exists()
        assert not Path("/tmp/appimage-was-run").exists(), "the AppImage must never be run"
    finally:
        d.close()


def j_install_hostile():
    tb = tarball("trojan", hostile=True)
    d = Depot(str(tb))
    try:
        find("Can't install this file", prefix=False, timeout=30)
        see_text("outside")
        press("Cancel", "push button")
        assert not list((HOME / ".local/opt").glob(".depot-*")), "nothing left behind"
    finally:
        d.close()


def j_cancel_install_cleans_up():
    tb = tarball("widget")
    d = Depot(str(tb))
    try:
        find("Where should it go?", prefix=False)
        assert list((HOME / ".local/opt").glob(".depot-unpack-*")), "it was unpacked for a look"
        press("Cancel", "push button")
        time.sleep(1.5)
        assert not list((HOME / ".local/opt").glob(".depot-unpack-*")), "cancelling throws it away"
        assert not (HOME / ".local/opt/widget").exists()
    finally:
        d.close()


def j_updates_offline():
    d = Depot()
    try:
        press("Updates", "list item")
        end = time.time() + 90
        while time.time() < end and find_now("Checking for updates…") is not None:
            time.sleep(0.5)
        # the container has no network: either nothing to do, or a clear way to try again
        if find_now("Try again", "push button") is not None:
            press("Try again", "push button")
            find("Try again", "push button", timeout=90)
        else:
            assert any("up to date" in t or "updates" in t.lower() for t in texts()), texts()[:30]
        # selecting apps makes no sense here, and the menu says so by greying it out
        item = menu_items()["Select Apps"]
        assert not sensitive(item), "Select Apps should be off on the Updates page"
        key("Escape")
    finally:
        d.close()


def j_close_while_working():
    reinstall_demo_debs()
    # the container's password step waits a while, so the window can be closed mid-way
    d = Depot(env={"DEPOT_TEST_SLOW": "6"})
    try:
        press("Demo paint", "label")
        press("Uninstall", "push button")
        see_text("Uninstall Demo paint?")
        answer("Uninstall")
        time.sleep(1)
        # closing the window from the desktop mid-way is refused, and the sheet says why
        window_action("window.close")
        see_text("Depot is still working", timeout=10)
        assert d.p.poll() is None, "the window must stay open"
        see_text("Demo paint was uninstalled", timeout=60)
        assert d.p.poll() is None, "Depot stayed open"
        assert not deb_installed("depot-demo-paint")
    finally:
        d.close()
        reinstall_demo_debs()


def j_every_button_has_a_name():
    """Screen readers say a control's name; a button without one is useless to their users."""
    manual_app("gamma")
    d = Depot()
    try:
        unnamed = []
        for screen in ("grid", "detail"):
            if screen == "detail":
                press("Gamma", "label")
                find("Uninstall", "push button")
            for n in walk(app_root()):
                try:
                    if n.get_role_name() in BUTTONS and on_screen(n) and not (n.get_name() or "").strip():
                        e = n.get_extents(Atspi.CoordType.WINDOW)
                        unnamed.append(f"{screen}: {n.get_role_name()} at {e.x},{e.y}")
                except Exception:
                    pass
        assert not unnamed, "controls without a spoken name: " + "; ".join(unnamed)
    finally:
        d.close()


def j_phone_width():
    # phones (and GNOME) show only a close button on windows, the layout 360 px is promised for
    cfg = HOME / ".config/gtk-4.0"
    cfg.mkdir(parents=True, exist_ok=True)
    (cfg / "settings.ini").write_text("[Settings]\ngtk-decoration-layout=appmenu:close\n")
    d = Depot()
    try:
        win = sh("xdotool search --onlyvisible --name '^Depot$' | head -1").stdout.strip()
        xdo("windowsize", win, "360", "720")
        time.sleep(2)
        shot("phone-width")
        width = find("Depot", "frame").get_extents(Atspi.CoordType.WINDOW).width
        assert width <= 400, f"the window didn't shrink to phone width (it's {width} px)"
        # on a phone the sidebar folds away and sorting and Refresh step aside, while the
        # essentials stay reachable
        assert find_now("Refresh", "push button") is None, "Refresh should give way on a phone"
        find("Main menu", "toggle button")
        find("Demo notes", "label")
        (cfg / "settings.ini").unlink()
        # nothing is cut off: the window's own Close button is still inside the window
        close = find("Close", "push button").get_extents(Atspi.CoordType.WINDOW)
        assert close.x + close.width <= width, f"the header bar is wider than the window ({close.x + close.width} > {width})"
    finally:
        d.close()


def j_view_modes_and_credits():
    d = Depot()
    try:
        for mode in ("List view", "Large grid", "Medium grid"):
            press(mode, "toggle button")
            find("Demo notes", "label")
        window_action("win.about")
        see_text("kimzam30")
        press("Credits")
        see_text("nhako.com")
    finally:
        d.close()


JOURNEYS = [
    j_cli_flags,
    j_browse_and_search,
    j_detail_and_back,
    j_menu_dialogs,
    j_view_modes_and_credits,
    j_select_and_trash,
    j_install_tarball_keep,
    j_install_appimage_move,
    j_install_hostile,
    j_cancel_install_cleans_up,
    j_updates_offline,
    j_every_button_has_a_name,
    j_phone_width,
    j_uninstall_deb,
    j_close_while_working,
]


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    want = sys.argv[1:]
    todo = [j for j in JOURNEYS if not want or any(w in j.__name__ for w in want)]
    failed = []
    for j in todo:
        name = j.__name__[2:]
        start = time.time()
        try:
            j()
            print(f"PASS  {name}  ({time.time() - start:.1f}s)")
        except Exception as e:
            png = shot(f"FAIL-{name}")
            print(f"FAIL  {name}: {e}\n      screenshot: {png.name}")
            if not isinstance(e, Fail | AssertionError):
                traceback.print_exc()
            failed.append(name)
        while OPEN:
            OPEN.pop().stop()
    print(f"\n{len(todo) - len(failed)} of {len(todo)} journeys passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
