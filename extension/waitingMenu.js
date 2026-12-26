// The top bar button with the number of waiting sessions, and its menu.
//
// The claude-focus binary knows which sessions are waiting (src/sessions.rs).
// It keeps a file per session; we watch that directory and ask `claude-focus
// list` what to show.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Pango from 'gi://Pango';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import * as Cli from './cli.js';
import {rememberedWindow, resolveWindow} from './windowMatch.js';

// While something is waiting, look again this often: starting an approved
// command or killing Claude changes no file. Also keeps the times current.
const POLL_SECONDS = 5;
// Collect the changes of one moment into one look.
const DEBOUNCE_MS = 100;
// More than fit on a small screen; `claude-focus list` has them all.
const MAX_ROWS = 8;

const ICONS = {
    permission: 'security-high-symbolic',
    question: 'dialog-question-symbolic',
    plan: 'view-list-symbolic',
    finished: 'object-select-symbolic',
};

function waitedFor(since) {
    const minutes = Math.floor((Date.now() / 1000 - since) / 60);
    if (minutes < 1)
        return 'now';
    if (minutes < 60)
        return `${minutes} min`;
    const hours = Math.floor(minutes / 60);
    return hours < 24 ? `${hours} h` : `${Math.floor(hours / 24)} d`;
}

export class WaitingMenu {
    // `sessionWindows` maps a session id to {prompt, windowId}: when the user
    // last sent it a prompt, and the window that had the focus then.
    constructor(ext, sessionWindows) {
        this._ext = ext;
        this._sessionWindows = sessionWindows;
        this._cancellable = new Gio.Cancellable();
        this._monitor = null;
        this._debounce = 0;
        this._poll = 0;
        this._loading = false;
        this._again = false;
        this._focusAtChange = null;
        this._shown = null;
        this._ages = [];

        this._button = new PanelMenu.Button(0.5, 'Claude Focus');
        const box = new St.BoxLayout({style_class: 'panel-status-indicators-box'});
        box.add_child(new St.Icon({gicon: ext.focusIcon, style_class: 'system-status-icon'}));
        this._badge = new St.Label({
            style_class: 'claude-focus-badge',
            y_align: Clutter.ActorAlign.CENTER,
            visible: false,
        });
        box.add_child(this._badge);
        this._button.add_child(box);
        this._button.menu.box.add_style_class_name('claude-focus-menu');
        this._button.menu.connect('open-state-changed', (_menu, open) => {
            if (open)
                this.refresh();
        });
        this._show({sessions: [], hooks_ok: true});
        Main.panel.addToStatusArea('claude-focus-waiting', this._button);
        this.refresh();
    }

    destroy() {
        this._cancellable.cancel();
        for (const id of [this._debounce, this._poll]) {
            if (id)
                GLib.source_remove(id);
        }
        this._debounce = this._poll = 0;
        this._monitor?.cancel();
        this._monitor = null;
        this._button.destroy();
        this._button = null;
    }

    // One look at a time; a change during it leads to one more.
    async refresh() {
        if (this._loading) {
            this._again = true;
            return;
        }
        this._loading = true;
        const focused = this._focusAtChange;
        this._focusAtChange = null;
        const data = await Cli.listWaiting(this._cancellable);
        this._loading = false;
        if (!this._button)
            return; // destroyed while we were waiting
        if (data) {
            this._watch(data.dir);
            this._remember(data.prompts, focused);
            this._show(data);
        }
        if (this._again) {
            this._again = false;
            this.refresh();
        }
    }

    _watch(dir) {
        if (this._monitor || !dir)
            return;
        this._monitor = Gio.File.new_for_path(dir)
            .monitor_directory(Gio.FileMonitorFlags.WATCH_MOVES, null);
        this._monitor.connect('changed', () => {
            // Note the focus now: by the time we know that this was a prompt,
            // the user may have moved on.
            this._focusAtChange ??= global.display.get_focus_window()?.get_id() ?? null;
            if (this._debounce)
                return;
            this._debounce = GLib.timeout_add(GLib.PRIORITY_DEFAULT, DEBOUNCE_MS, () => {
                this._debounce = 0;
                this.refresh();
                return GLib.SOURCE_REMOVE;
            });
        });
    }

    // A session whose prompt is new was just typed in, so `focused` is its
    // window. Unknown (null) after a login or unlock: keep what we had.
    _remember(prompts, focused) {
        for (const id of this._sessionWindows.keys()) {
            if (!(id in prompts))
                this._sessionWindows.delete(id);
        }
        for (const [id, prompt] of Object.entries(prompts)) {
            const known = this._sessionWindows.get(id);
            if (known?.prompt !== prompt)
                this._sessionWindows.set(id, {prompt, windowId: focused ?? known?.windowId});
        }
    }

    // The id of the window that the session with this marker was last typed in.
    windowIdOf(marker) {
        return rememberedWindow(this._sessionWindows, marker);
    }

    _show({sessions, hooks_ok: hooksOk}) {
        const n = sessions.length;
        this._badge.text = `${n}`;
        this._badge.visible = n > 0;
        this._button.accessible_name = `Claude Focus, ${n} waiting`;

        if (n > 0 && !this._poll) {
            this._poll = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, POLL_SECONDS, () => {
                this.refresh();
                return GLib.SOURCE_CONTINUE;
            });
        } else if (n === 0 && this._poll) {
            GLib.source_remove(this._poll);
            this._poll = 0;
        }

        // Rebuilding would take the hover and keyboard focus from an open menu,
        // so do that only when more than the times changed.
        const shown = JSON.stringify([sessions, hooksOk]);
        if (shown !== this._shown) {
            this._shown = shown;
            this._rebuild(sessions, hooksOk);
        }
        for (const [label, since] of this._ages)
            label.text = waitedFor(since);
    }

    _rebuild(sessions, hooksOk) {
        const {menu} = this._button;
        menu.removeAll();
        this._ages = [];

        const n = sessions.length;
        const heading = n === 0 ? 'Nothing is waiting for you'
            : n === 1 ? '1 session is waiting' : `${n} sessions are waiting`;
        this._addText(heading, 'claude-focus-heading');
        for (const session of sessions.slice(0, MAX_ROWS))
            menu.addMenuItem(this._row(session));
        if (n > MAX_ROWS)
            this._addText(`${n - MAX_ROWS} more: run claude-focus list`);

        if (!hooksOk) {
            menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
            menu.addAction('Setup is incomplete: open Settings ▸ Diagnostics',
                () => this._ext.openPreferences());
        }
    }

    _addText(text, styleClass = '') {
        const item = new PopupMenu.PopupMenuItem(text, {reactive: false, can_focus: false});
        item.label.add_style_class_name(`claude-focus-text ${styleClass}`);
        this._button.menu.addMenuItem(item);
    }

    _row({id, project, reason, label, detail, since}) {
        const item = new PopupMenu.PopupBaseMenuItem({style_class: 'claude-focus-row'});
        item.accessible_name = [project, label, detail].filter(Boolean).join(', ');
        item.connect('activate', () => this._goTo(id));

        item.add_child(new St.Icon({
            icon_name: ICONS[reason] ?? ICONS.permission,
            style_class: `claude-focus-reason claude-focus-${reason}`,
            y_align: Clutter.ActorAlign.START,
        }));

        const text = new St.BoxLayout({x_expand: true});
        // Set here because St.BoxLayout lost `vertical` in GNOME 51, and only
        // has `orientation` since 48.
        text.layout_manager.orientation = Clutter.Orientation.VERTICAL;
        const line = (string, styleClass) => {
            const l = new St.Label({text: string, style_class: styleClass, x_expand: true});
            l.clutter_text.ellipsize = Pango.EllipsizeMode.END;
            return l;
        };
        const top = new St.BoxLayout();
        top.add_child(line(project, 'claude-focus-project'));
        const age = new St.Label({style_class: 'claude-focus-dim'});
        this._ages.push([age, since]);
        top.add_child(age);
        text.add_child(top);
        text.add_child(line(label, ''));
        if (detail)
            text.add_child(line(detail, 'claude-focus-dim'));
        item.add_child(text);
        return item;
    }

    // The session stays listed until it's answered, not just looked at.
    async _goTo(id) {
        const target = await Cli.focusTarget(id);
        if (!this._button)
            return;
        if (target.error) {
            Main.notifyError('Claude Focus', target.error);
            this.refresh();
            return;
        }
        const win = resolveWindow(this._ext.windows(), target.marker,
            this._ext.terminalPid(target.pid), this._sessionWindows.get(id)?.windowId).win;
        if (win)
            this._ext.raise(win, target.duration_ms, target.border_width, target.border_color);
        else
            Main.notifyError('Claude Focus', "Couldn't find that session's terminal window");
    }
}
