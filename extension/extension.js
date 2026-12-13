import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import St from 'gi://St';
import Meta from 'gi://Meta';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {QuickMenuToggle, SystemIndicator} from 'resource:///org/gnome/shell/ui/quickSettings.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Cli from './cli.js';

const IFACE_XML = `
<node>
  <interface name="org.gnome.Shell.Extensions.FocusByPid">
    <method name="ActivateByPid">
      <arg type="u" direction="in" name="pid"/>
      <arg type="b" direction="out" name="success"/>
    </method>
    <method name="HighlightByPid">
      <arg type="u" direction="in" name="pid"/>
      <arg type="u" direction="in" name="duration_ms"/>
      <arg type="b" direction="out" name="success"/>
    </method>
    <method name="HighlightBySession">
      <arg type="s" direction="in" name="marker"/>
      <arg type="u" direction="in" name="pid"/>
      <arg type="u" direction="in" name="duration_ms"/>
      <arg type="b" direction="out" name="found"/>
      <arg type="b" direction="out" name="already_focused"/>
    </method>
  </interface>
</node>`;

const BORDER_WIDTH = 3;
const BORDER_COLOR = '#00ff41';
const FADE_DURATION = 300;

// The Quick Settings tile: click = on/off, chevron = mode, sound, test, settings.
const FocusToggle = GObject.registerClass(
class FocusToggle extends QuickMenuToggle {
    _init(ext) {
        super._init({title: 'Claude Focus', subtitle: '', gicon: ext.focusIcon, toggleMode: true});
        this._ext = ext;
        this._syncing = false;

        this.menu.setHeader(ext.focusIcon, 'Claude Focus');

        this._modeItems = new Map();
        for (const [id, label] of Cli.MODES) {
            const item = new PopupMenu.PopupMenuItem(label);
            item.connect('activate', () => ext.setValue('mode', id));
            this.menu.addMenuItem(item);
            this._modeItems.set(id, item);
        }

        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        this._sound = new PopupMenu.PopupSwitchMenuItem('Play sound', false);
        this._sound.connect('toggled', (_item, state) => ext.setValue('play_sound', state));
        this.menu.addMenuItem(this._sound);
        this._test = this.menu.addAction('Send test notification', () => ext.sendTest());

        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        // Shown only when a newer release is out; installing happens in
        // Settings ▸ Diagnostics, which shows progress and the result.
        this._update = this.menu.addAction('Update available', () => ext.showPreferences());
        this._update.visible = false;
        this.menu.addAction('Claude Focus Settings…', () => ext.showPreferences());

        // `checked` flips on click (toggleMode). sync() also sets it, so ignore
        // the notifications our own updates cause.
        this.connect('notify::checked', () => {
            if (!this._syncing)
                ext.toggleEnabled(this.checked);
        });
        // Re-check on open, so installing/updating the binary or fixing the
        // config shows up without logging out.
        this.menu.connect('open-state-changed', (_menu, open) => {
            if (open)
                ext.refresh();
        });
    }

    // `info` from Cli.checkUpdate, or null to hide. Source builds are updated
    // with git, so they don't get the prompt.
    setUpdate(info) {
        const show = Boolean(info?.update_available && info.channel === 'release');
        this._update.visible = show;
        if (show)
            this._update.label.text = `Update available: ${info.latest} — open Settings`;
    }

    sync(state) {
        const ok = state.status === 'ok';
        const cfg = ok ? state.config : null;
        this._syncing = true;
        this.checked = ok && cfg.enabled;
        this._syncing = false;
        if (state.status === 'missing')
            this.subtitle = 'Not installed';
        else if (state.status === 'outdated')
            this.subtitle = 'Update needed';
        else if (state.status === 'ui-outdated')
            this.subtitle = 'Log out to finish update';
        else if (state.error)
            this.subtitle = 'Config error';
        else
            this.subtitle = cfg.enabled ? Cli.modeLabel(cfg.mode) : 'Off';

        for (const [id, item] of this._modeItems) {
            item.setOrnament(ok && cfg.mode === id
                ? PopupMenu.Ornament.CHECK : PopupMenu.Ornament.NONE);
            item.setSensitive(ok);
        }
        if (!ok || cfg.check_for_updates === false)
            this.setUpdate(null);
        this._sound.setToggleState(ok && cfg.play_sound);
        this._sound.setSensitive(ok);
        this._test.setSensitive(ok);
    }
});

const FocusIndicator = GObject.registerClass(
class FocusIndicator extends SystemIndicator {
    _init(ext) {
        super._init();
        // Small icon in the top bar, shown only while claude-focus is on.
        this._icon = this._addIndicator();
        this._icon.gicon = ext.focusIcon;
        this._icon.visible = false;

        this.toggle = new FocusToggle(ext);
        this.quickSettingsItems.push(this.toggle);
    }

    sync(state) {
        this._icon.visible = state.status === 'ok' && state.config.enabled;
        this.toggle.sync(state);
    }
});

export default class FocusByPidExtension extends Extension {
    _dbusId = null;
    _highlights = [];
    _timeouts = [];
    _indicator = null;
    _cancellable = null;
    _unwatch = null;
    _watchedPath = null;
    _state = {status: 'missing'};
    _updateTimer = 0;

    enable() {
        this._impl = Gio.DBusExportedObject.wrapJSObject(IFACE_XML, this);
        this._impl.export(
            Gio.DBus.session,
            '/org/gnome/Shell/Extensions/FocusByPid'
        );

        this._dbusId = Gio.DBus.session.own_name(
            'org.gnome.Shell.Extensions.FocusByPid',
            Gio.BusNameOwnerFlags.NONE,
            null,
            null
        );

        // The settings UI is optional: if this Shell's Quick Settings API
        // differs, log and carry on — auto-focus over D-Bus must keep working.
        try {
            this._enableUi();
        } catch (e) {
            console.error(`claude-focus: Quick Settings toggle unavailable: ${e}`);
            this._disableUi();
        }
    }

    disable() {
        this._disableUi();
        this._clearHighlights();
        if (this._impl) {
            this._impl.unexport();
            this._impl = null;
        }
        if (this._dbusId) {
            Gio.DBus.session.unown_name(this._dbusId);
            this._dbusId = null;
        }
    }

    _enableUi() {
        this.focusIcon = Gio.icon_new_for_string(
            this.dir.get_child('claude-focus-symbolic.svg').get_path());
        this._cancellable = new Gio.Cancellable();
        this._indicator = new FocusIndicator(this);
        Main.panel.statusArea.quickSettings.addExternalIndicator(this._indicator, 2);
        this._indicator.sync(this._state);
        this.refresh();

        // Look for a new release a minute after login, then every 6 hours.
        // The binary caches GitHub's answer, so this asks GitHub at most once
        // per 6 hours; turned off by check_for_updates = false.
        this._updateTimer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 60, () => {
            this._checkUpdates();
            this._updateTimer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 6 * 60 * 60, () => {
                this._checkUpdates();
                return GLib.SOURCE_CONTINUE;
            });
            return GLib.SOURCE_REMOVE;
        });
    }

    async _checkUpdates() {
        const st = this._state;
        if (st.status !== 'ok' || st.config.check_for_updates === false)
            return;
        const info = await Cli.checkUpdate(false, this._cancellable);
        this._indicator?.toggle.setUpdate(info);
    }

    _disableUi() {
        if (this._updateTimer)
            GLib.source_remove(this._updateTimer);
        this._updateTimer = 0;
        this._cancellable?.cancel();
        this._cancellable = null;
        this._unwatch?.();
        this._unwatch = null;
        this._watchedPath = null;
        if (this._indicator) {
            this._indicator.quickSettingsItems.forEach(item => item.destroy());
            this._indicator.destroy();
            this._indicator = null;
        }
    }

    // Re-read settings from the binary and update the tile. Also (re)starts
    // watching the config file so `claude-focus on/off` in a terminal shows up.
    async refresh() {
        const state = await Cli.loadState(this._cancellable);
        if (!this._indicator)
            return; // disabled while we were waiting
        this._state = state;
        this._indicator.sync(state);
        const paths = state.status === 'ok' ? Cli.watchPathsOf(state).join('\n') : null;
        if (paths && paths !== this._watchedPath) {
            this._unwatch?.();
            this._watchedPath = paths;
            this._unwatch = Cli.watchConfig(paths.split('\n'), () => this.refresh());
        }
    }

    async toggleEnabled(wanted) {
        // The state may be stale (binary installed or updated since we last
        // looked, config fixed by hand): check again before giving up.
        if (this._state.status !== 'ok' || this._state.error)
            await this.refresh();
        if (this._state.status !== 'ok' || this._state.error) {
            // Undo the flip; Preferences explains what's wrong and how to fix it.
            this._indicator?.sync(this._state);
            this.showPreferences();
            return;
        }
        await this._report(Cli.setEnabled(wanted));
    }

    showPreferences() {
        Main.panel.closeQuickSettings();
        this.openPreferences();
    }

    async setValue(key, value) {
        await this._report(Cli.setValue(key, value));
    }

    async sendTest() {
        await this._report(Cli.sendTest());
    }

    async _report(pending) {
        const r = await pending;
        if (!r.ok)
            Main.notifyError('Claude Focus', r.stderr || 'Command failed');
        await this.refresh();
    }

    _clearHighlights() {
        for (const id of this._timeouts)
            GLib.source_remove(id);
        this._timeouts = [];

        for (const borders of this._highlights) {
            for (const b of borders)
                b.destroy();
        }
        this._highlights = [];
    }

    ActivateByPid(pid) {
        const win = this._findBestWindowByPid(pid);
        if (!win) return false;

        const workspace = win.get_workspace();
        const activeWorkspace = global.workspace_manager.get_active_workspace();

        if (workspace && workspace !== activeWorkspace) {
            workspace.activate(global.get_current_time());
        }

        Main.activateWindow(win);
        return true;
    }

    HighlightByPid(pid, duration_ms) {
        const win = this._findBestWindowByPid(pid);
        if (!win) return false;

        const workspace = win.get_workspace();
        const activeWorkspace = global.workspace_manager.get_active_workspace();

        // Switch workspace first only if the window lives on another one...
        if (workspace && workspace !== activeWorkspace) {
            workspace.activate(global.get_current_time());
        }
        // ...then ALWAYS raise/activate it. Previously this was inside the
        // cross-workspace branch, so a same-workspace window got a border but
        // was never raised (contradicting the README). ActivateByPid already
        // calls activateWindow unconditionally — this mirrors it.
        Main.activateWindow(win);

        this._highlightWindow(win, duration_ms || 3000);
        return true;
    }

    HighlightBySession(marker, pid, duration_ms) {
        const win = this._resolveWindow(marker, pid);
        if (!win) return [false, false];

        // 4.3a: if it's already the focused window, do nothing (no flash).
        if (global.display.get_focus_window() === win) {
            return [true, true];
        }

        const workspace = win.get_workspace();
        const activeWorkspace = global.workspace_manager.get_active_workspace();
        if (workspace && workspace !== activeWorkspace) {
            workspace.activate(global.get_current_time());
        }
        Main.activateWindow(win);
        this._highlightWindow(win, duration_ms || 3000);
        return [true, false];
    }

    _resolveWindow(marker, pid) {
        // 1. Precise: a window whose title carries this session's marker.
        if (marker) {
            const tagged = global.get_window_actors()
                .map(actor => actor.get_meta_window())
                .filter(win => {
                    if (!win) return false;
                    const title = win.get_title();
                    return title !== null && title.includes(marker);
                });
            if (tagged.length > 0) {
                tagged.sort((a, b) => b.get_user_time() - a.get_user_time());
                return tagged[0];
            }
        }
        // 2. Fallback: today's PID + most-recently-focused selection.
        return this._findBestWindowByPid(pid);
    }

    _findBestWindowByPid(pid) {
        const actors = global.get_window_actors();
        const matches = [];
        for (const actor of actors) {
            const win = actor.get_meta_window();
            if (win && win.get_pid() === pid) {
                matches.push(win);
            }
        }
        if (matches.length === 0) return null;
        // Sort by most recently focused first
        matches.sort((a, b) => b.get_user_time() - a.get_user_time());
        return matches[0];
    }

    _highlightWindow(win, duration_ms) {
        const rect = win.get_frame_rect();
        const bw = BORDER_WIDTH;

        const borders = [
            // Top
            this._createBorder(rect.x - bw, rect.y - bw, rect.width + 2 * bw, bw),
            // Bottom
            this._createBorder(rect.x - bw, rect.y + rect.height, rect.width + 2 * bw, bw),
            // Left
            this._createBorder(rect.x - bw, rect.y, bw, rect.height),
            // Right
            this._createBorder(rect.x + rect.width, rect.y, bw, rect.height),
        ];

        this._highlights.push(borders);

        const timeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, duration_ms, () => {
            for (const border of borders) {
                border.ease({
                    opacity: 0,
                    duration: FADE_DURATION,
                    onComplete: () => border.destroy(),
                });
            }
            const idx = this._highlights.indexOf(borders);
            if (idx >= 0) this._highlights.splice(idx, 1);
            const tidx = this._timeouts.indexOf(timeoutId);
            if (tidx >= 0) this._timeouts.splice(tidx, 1);
            return GLib.SOURCE_REMOVE;
        });
        this._timeouts.push(timeoutId);
    }

    _createBorder(x, y, width, height) {
        const border = new St.Bin({
            style: `background-color: ${BORDER_COLOR};`,
            x, y, width, height,
            reactive: false,
        });
        Main.layoutManager.uiGroup.add_child(border);
        return border;
    }
}
