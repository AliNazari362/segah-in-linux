// Segah clock-hover helper for GNOME on Wayland.
//
// Wayland compositors deliberately do not let client applications watch the
// global pointer or locate other windows, so Segah cannot detect the pointer
// hovering over GNOME's panel clock by itself (on X11 it does exactly that).
// This tiny extension bridges that one gap from inside the shell: it watches
// the clock actor, asks the running Segah daemon to show/hide its popover
// after the same 500 ms steady-hover delay the original Windows build used,
// and places Segah's window next to the clock with the shell's own window
// management — the position Wayland withholds from clients.
//
// It is a no-op on X11 sessions, where Segah polls the pointer natively.
// Segah itself remains a plain, desktop-independent Rust daemon; this file
// is only an optional convenience for GNOME/Wayland users.

import Meta from 'gi://Meta';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Clutter from 'gi://Clutter';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const HOVER_DELAY_MS = 500;
const PLACE_POLL_MS = 50;
const PLACE_TIMEOUT_MS = 2000;
const PLACE_GAP = 6; // px between clock and card, as in the Windows build
const APP_TITLE = 'Segah';

function runSegah(args) {
    try {
        Gio.Subprocess.new(['segah', ...args], Gio.SubprocessFlags.NONE);
    } catch (e) {
        // Segah is not installed (yet); hovering simply does nothing.
    }
}

export default class SegahClockHoverExtension extends Extension {
    enable() {
        this._clockActor = null;
        this._enterId = 0;
        this._leaveId = 0;
        this._pressId = 0;
        this._enterTimer = 0;
        this._placeTimer = 0;
        this._shownByHover = false;

        if (!Meta.is_wayland_compositor())
            return; // X11: Segah's own pointer polling covers this.

        const area = Main.panel?.statusArea?.dateMenu;
        const actor = area?.actor ?? area;
        if (!actor)
            return;
        this._clockActor = actor;

        this._enterId = actor.connect('enter-event', () => {
            this._scheduleShow();
            return Clutter.EVENT_PROPAGATE;
        });
        this._leaveId = actor.connect('leave-event', () => {
            this._cancelEnter();
            this._hideIfShownByHover();
            return Clutter.EVENT_PROPAGATE;
        });
        this._pressId = actor.connect('button-press-event', () => {
            // The user clicked the clock: leave the click to GNOME's own
            // calendar flyout, exactly like the Windows build leaves it to
            // the taskbar clock.
            this._cancelEnter();
            this._hideIfShownByHover();
            return Clutter.EVENT_PROPAGATE;
        });
    }

    disable() {
        this._cancelEnter();
        this._cancelPlace();
        this._hideIfShownByHover();
        if (this._clockActor) {
            for (const id of [this._enterId, this._leaveId, this._pressId]) {
                if (id)
                    this._clockActor.disconnect(id);
            }
        }
        this._clockActor = null;
        this._enterId = this._leaveId = this._pressId = 0;
    }

    _scheduleShow() {
        if (this._enterTimer)
            return;
        this._enterTimer = GLib.timeout_add(
            GLib.PRIORITY_DEFAULT, HOVER_DELAY_MS, () => {
                this._enterTimer = 0;
                runSegah(['--show']);
                this._shownByHover = true;
                this._placeWindow();
                return GLib.SOURCE_REMOVE;
            });
    }

    _cancelEnter() {
        if (this._enterTimer) {
            GLib.source_remove(this._enterTimer);
            this._enterTimer = 0;
        }
    }

    _cancelPlace() {
        if (this._placeTimer) {
            GLib.source_remove(this._placeTimer);
            this._placeTimer = 0;
        }
    }

    _hideIfShownByHover() {
        this._cancelPlace();
        if (this._shownByHover) {
            this._shownByHover = false;
            runSegah(['--hide']);
        }
    }

    _clockRect() {
        if (!this._clockActor)
            return null;
        const [x, y] = this._clockActor.get_transformed_position();
        const [w, h] = this._clockActor.get_size();
        if (w <= 0 || h <= 0)
            return null;
        return {x, y, w, h};
    }

    _findSegahWindow() {
        for (const actor of global.get_window_actors()) {
            const win = actor.meta_window;
            if (win && win.get_title() === APP_TITLE && !win.is_hidden())
                return win;
        }
        return null;
    }

    _placeWindow() {
        this._cancelPlace();
        const clock = this._clockRect();
        if (!clock)
            return;
        const deadline = GLib.get_monotonic_time() + PLACE_TIMEOUT_MS * 1000;
        const poll = () => {
            if (!this._shownByHover) {
                this._placeTimer = 0;
                return GLib.SOURCE_REMOVE;
            }
            const win = this._findSegahWindow();
            if (win) {
                const frame = win.get_frame_rect();
                const work = win.get_work_area_for_monitor(win.get_monitor());
                const clockCx = clock.x + clock.w / 2;
                const clockCy = clock.y + clock.h / 2;
                // Card below a top-panel clock, above a bottom-panel one —
                // the same flip the Windows build does.
                const below = clockCy < work.y + work.height / 2;
                let x = Math.round(clockCx - frame.width / 2);
                let y = below
                    ? clock.y + clock.h + PLACE_GAP
                    : clock.y - frame.height - PLACE_GAP;
                x = Math.max(work.x + 4,
                    Math.min(x, work.x + work.width - frame.width - 4));
                y = Math.max(work.y + 4,
                    Math.min(y, work.y + work.height - frame.height - 4));
                win.move_frame(global.get_current_time(),
                    Math.round(x), Math.round(y));
                this._placeTimer = 0;
                return GLib.SOURCE_REMOVE;
            }
            if (GLib.get_monotonic_time() >= deadline) {
                this._placeTimer = 0;
                return GLib.SOURCE_REMOVE;
            }
            return GLib.SOURCE_CONTINUE;
        };
        this._placeTimer = GLib.timeout_add(
            GLib.PRIORITY_DEFAULT, PLACE_POLL_MS, poll);
    }
}
