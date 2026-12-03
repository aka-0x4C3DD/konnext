#!/usr/bin/env python3
"""Answers the REAL xdg-desktop-portal-gnome consent dialogs through AT-SPI.

Runs inside the isolated tier-3 desktop session.  It behaves like the human the
portal expects: it finds the portal's dialog windows in the accessibility tree,
switches on every unchecked switch/toggle, then presses the affirmative button
(Share / Allow).  Nothing is mocked: the dialog, the portal backend, mutter and
the EIS stream stay real, and the test under run is untouched.
"""

import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402  (needs require_version first)

AFFIRMATIVE = {"share", "allow", "select", "start", "ok"}
SWITCH_ROLES = {Atspi.Role.TOGGLE_BUTTON, Atspi.Role.SWITCH}
MAX_DEPTH = 14


def log(msg):
    print(f"[consent] {msg}", file=sys.stderr, flush=True)


def walk(node, depth=0):
    if depth > MAX_DEPTH:
        return
    yield node
    for i in range(node.get_child_count()):
        try:
            child = node.get_child_at_index(i)
        except Exception:  # noqa: BLE001  (stale node while windows churn)
            continue
        if child is not None:
            yield from walk(child, depth + 1)


def has(node, state):
    return node.get_state_set().contains(state)


def press(node):
    try:
        return node.get_action_iface() is not None and Atspi.Action.do_action(node, 0)
    except Exception:  # noqa: BLE001
        return False


def answer(app):
    """Flip every off switch, then press the affirmative button if enabled."""
    acted = False
    for node in walk(app):
        role = node.get_role()
        name = (node.get_name() or "").strip().lower().replace("_", "")
        if role in SWITCH_ROLES and has(node, Atspi.StateType.SENSITIVE):
            if not has(node, Atspi.StateType.CHECKED) and press(node):
                log(f"switched on '{node.get_name()}' in {app.get_name()}")
                acted = True
        elif (
            role == Atspi.Role.PUSH_BUTTON
            and name in AFFIRMATIVE
            and has(node, Atspi.StateType.SENSITIVE)
            and has(node, Atspi.StateType.SHOWING)
        ):
            if press(node):
                log(f"pressed '{node.get_name()}' in {app.get_name()}")
                acted = True
    return acted


def main():
    Atspi.init()
    log("watching for portal consent dialogs")
    desktop = Atspi.get_desktop(0)
    while True:
        for i in range(desktop.get_child_count()):
            try:
                app = desktop.get_child_at_index(i)
                if app is not None and "portal" in (app.get_name() or "").lower():
                    answer(app)
            except Exception:  # noqa: BLE001
                continue
        time.sleep(0.5)


if __name__ == "__main__":
    main()
